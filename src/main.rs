#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod model;
mod style;
mod tools;

use eframe::egui::{self, vec2, Align, Color32, Layout, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use model::Ev;
use serde_json::{json, Value};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};
use std::{fs, path::PathBuf, process, thread};
use style::*;

struct Chat {
    id: u64,
    name: String,
    msgs: Vec<Value>,
}

impl Chat {
    fn new(id: u64) -> Self { Chat { id, name: String::new(), msgs: Vec::new() } }
    fn title(&self) -> String {
        if !self.name.is_empty() { return self.name.clone(); }
        self.msgs.first().and_then(|m| m["content"].as_str()).unwrap_or("Chat baru").chars().take(28).collect()
    }
    fn ws(&self) -> PathBuf { format!("data/ws/{}", self.id).into() }
}

struct Reply {
    chat: u64,
    rx: mpsc::Receiver<Ev>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct App {
    chats: Vec<Chat>,
    current: usize,
    cfg: Value,
    input: String,
    search: String,
    status: String,
    image: Option<String>,
    reply: Option<Reply>,
    server: Option<process::Child>,
    progress: Arc<Mutex<String>>,
    cancel: Arc<AtomicBool>,
    voice: Option<process::Child>,
    settings: bool,
    menu: bool,
    side: bool,
    confirm_delete: bool,
    shown_at: f64,
    screen: (bool, u64),
    cache: CommonMarkCache,
}

impl App {
    fn load() -> Self {
        let read = |p: &str| fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_default();
        // format lama: daftar array pesan, id = urutan
        let mut chats: Vec<Chat> = read("data/history.json").as_array().cloned().unwrap_or_default().into_iter().enumerate()
            .map(|(i, v)| match v.as_array() {
                Some(m) => Chat { id: i as u64, name: String::new(), msgs: m.clone() },
                None => Chat {
                    id: v["id"].as_u64().unwrap_or(i as u64),
                    name: v["name"].as_str().unwrap_or("").into(),
                    msgs: v["msgs"].as_array().cloned().unwrap_or_default(),
                },
            })
            .collect();
        if chats.is_empty() { chats.push(Chat::new(0)); }
        let mut cfg = read("data/config.json");
        if !cfg.is_object() { cfg = json!({"model": "E2B", "gpu": false, "js": true, "memory": "", "server": "", "custom": ""}); }
        let mut app = App::default();
        app.current = chats.len() - 1;
        app.chats = chats;
        app.cfg = cfg;
        app.side = true;
        app
    }
    fn persist(&self) {
        let chats: Vec<Value> = self.chats.iter().map(|c| json!({"id": c.id, "name": c.name, "msgs": c.msgs})).collect();
        let saved = fs::create_dir_all("data")
            .and_then(|_| fs::write("data/history.json", json!(chats).to_string()))
            .and_then(|_| fs::write("data/config.json", self.cfg.to_string()));
        if let Err(e) = saved { eprintln!("{e}"); }
    }
    fn get(&self, key: &str) -> String { self.cfg[key].as_str().unwrap_or("").into() }
    fn new_chat(&mut self) {
        if !self.chats[self.current].msgs.is_empty() {
            let id = self.chats.iter().map(|c| c.id).max().unwrap_or(0) + 1;
            self.chats.push(Chat::new(id));
            self.current = self.chats.len() - 1;
        }
        self.image = None;
        self.settings = false;
    }
    fn delete(&mut self) {
        let c = self.chats.remove(self.current);
        let _ = fs::remove_dir_all(c.ws());
        if self.chats.is_empty() { self.chats.push(Chat::new(c.id + 1)); }
        self.current = self.chats.len() - 1;
        self.persist();
    }
    fn stop_server(&mut self) {
        if let Some(mut c) = self.server.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    fn start_server(&mut self) -> Result<(), String> {
        if let Some(c) = &mut self.server {
            if matches!(c.try_wait(), Ok(None)) { return Ok(()); }
        }
        let (exe, id) = (self.get("server"), self.get("model"));
        if exe.is_empty() { return Err("Pilih llama-server di Pengaturan".into()); }
        let [mut file, mmproj] = model::files(&id);
        if id == "custom" { file = self.get("custom").into(); }
        if !file.is_file() { return Err("Unduh atau pilih model di Pengaturan".into()); }
        let mut cmd = process::Command::new(exe);
        cmd.arg("-m").arg(file).args(["--port", "8089", "--jinja", "-c", "8192", "-ngl"])
            .arg(if self.cfg["gpu"] == true { "99" } else { "0" });
        if id != "custom" && mmproj.is_file() { cmd.arg("--mmproj").arg(mmproj); }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // tanpa jendela konsol
        self.server = Some(cmd.spawn().map_err(|e| e.to_string())?);
        Ok(())
    }
    fn send(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.reply.is_some() { return; }
        if let Err(e) = self.start_server() {
            self.status = e;
            self.settings = true;
            return;
        }
        self.input.clear();
        let mut msg = json!({"role": "user", "content": text});
        if let Some(p) = self.image.take() { msg["image"] = p.into(); }
        self.chats[self.current].msgs.push(msg);
        self.answer();
    }
    fn answer(&mut self) {
        if let Err(e) = self.start_server() { self.status = e; return; }
        let c = &mut self.chats[self.current];
        let history = c.msgs.clone();
        c.msgs.push(json!({"role": "assistant", "content": ""}));
        let system = format!("Kamu asisten pemecah masalah. Jawab dalam bahasa pengguna.\nIngatan tentang pengguna: {}", self.cfg["memory"].as_str().unwrap_or(""));
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (js, ws, flag, id) = (self.cfg["js"] == true, c.ws(), stop.clone(), c.id);
        thread::spawn(move || model::ask(history, system, js, ws, flag, tx));
        self.reply = Some(Reply { chat: id, rx, stop });
        self.status = "Berpikir… (pertama kali memuat model)".into();
        self.persist();
    }
    fn finish(&mut self, note: &str) {
        let Some(r) = self.reply.take() else { return };
        r.stop.store(true, Ordering::Relaxed);
        if let Some(m) = self.chats.iter_mut().find(|c| c.id == r.chat).and_then(|c| c.msgs.last_mut()) {
            let t = format!("{}\n\n{note}", m["content"].as_str().unwrap_or(""));
            m["content"] = t.trim().into();
        }
        self.status.clear();
        self.persist();
    }
    fn poll(&mut self) {
        while let Some(ev) = self.reply.as_ref().and_then(|r| r.rx.try_recv().ok()) {
            match ev {
                Ev::Token(t) => {
                    self.status = "Menjawab…".into();
                    let id = self.reply.as_ref().map(|r| r.chat);
                    if let Some(m) = self.chats.iter_mut().find(|c| Some(c.id) == id).and_then(|c| c.msgs.last_mut()) {
                        let all = m["content"].as_str().unwrap_or("").to_string() + &t;
                        m["content"] = all.into();
                    }
                }
                Ev::Done(Ok(())) => self.finish(""),
                Ev::Done(Err(e)) => self.finish(&format!("⚠ Gagal: {e}")),
            }
        }
        if self.reply.is_some() && self.server.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None))) {
            self.finish("⚠ llama-server berhenti. Cek model, versi llama.cpp, dan sisa RAM.");
        }
    }
    fn speak(&mut self, text: &str) {
        self.quiet();
        #[cfg(windows)]
        {
            use std::{io::Write, os::windows::process::CommandExt};
            let script = "Add-Type -AssemblyName System.Speech; [Console]::InputEncoding=[Text.Encoding]::UTF8; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak([Console]::In.ReadToEnd())";
            if let Ok(mut c) = process::Command::new("powershell").args(["-NoProfile", "-Command", script])
                .stdin(process::Stdio::piped()).creation_flags(0x0800_0000).spawn() {
                if let Some(mut i) = c.stdin.take() { let _ = i.write_all(text.as_bytes()); }
                self.voice = Some(c);
            }
        }
        #[cfg(not(windows))]
        { let _ = text; self.status = "Bacakan hanya tersedia di Windows".into(); }
    }
    fn quiet(&mut self) {
        if let Some(mut c) = self.voice.take() { let _ = c.kill(); }
    }
    fn attach(&mut self, kind: usize) {
        let dialog = match kind {
            1 => rfd::FileDialog::new().add_filter("Gambar", &["png", "jpg", "jpeg"]),
            2 => rfd::FileDialog::new().add_filter("Musik", &["mp3", "wav", "flac", "m4a", "ogg"]),
            _ => rfd::FileDialog::new(),
        };
        let Some(f) = dialog.pick_file() else { return };
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if kind == 2 {
            let mb = fs::metadata(&f).map(|m| m.len() as f64 / 1e6).unwrap_or(0.0);
            self.chats[self.current].msgs.push(json!({"role": "user", "content": format!("Saya melampirkan musik: {name} ({mb:.1} MB)")}));
            self.persist();
            return;
        }
        let ws = self.chats[self.current].ws();
        self.status = match tools::import(&f, &ws) {
            Ok(()) => {
                if kind == 1 { self.image = Some(ws.join(&name).to_string_lossy().into_owned()); }
                format!("Terlampir: {name}")
            }
            Err(e) => e.to_string(),
        };
    }

    fn drawer(&mut self, ui: &mut egui::Ui) {
        card(Color32::from_rgb(73, 36, 140)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                orb(ui, 44.0, self.reply.is_some());
                ui.vertical(|ui| {
                    ui.label(RichText::new("IA Assistant").size(20.0).color(Color32::WHITE));
                    ui.label(RichText::new(format!("Offline · {}", self.get("model"))).color(LILAC));
                });
            });
        });
        let wide = vec2(ui.available_width(), 40.0);
        if ui.add(primary("+ Chat baru", INK).min_size(wide)).clicked() { self.new_chat(); }
        ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Cari chat").desired_width(f32::INFINITY).margin(10.0));
        if ui.add(egui::Button::new("⚙ Pengaturan").min_size(wide)).clicked() { self.settings = !self.settings; }
        let find = self.search.to_lowercase();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for i in (0..self.chats.len()).rev() {
                let c = &self.chats[i];
                if !find.is_empty() && !c.title().to_lowercase().contains(&find)
                    && !c.msgs.iter().any(|m| m["content"].as_str().is_some_and(|t| t.to_lowercase().contains(&find))) { continue; }
                let selected = i == self.current;
                let (title, count) = (c.title(), c.msgs.len());
                card(if selected { Color32::from_rgb(230, 218, 252) } else { Color32::WHITE }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if ui.add(egui::Label::new(RichText::new(title).strong()).truncate().sense(egui::Sense::click())).clicked() {
                        self.current = i;
                        self.image = None;
                        self.settings = false;
                        self.confirm_delete = false;
                    }
                    ui.small(format!("{count} pesan"));
                    if selected && i == self.current {
                        ui.add(egui::TextEdit::singleline(&mut self.chats[i].name).hint_text("Ganti nama").desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            if ui.button("Ekspor ZIP").clicked() {
                                if let Some(dest) = rfd::FileDialog::new().set_file_name("hasil.zip").save_file() {
                                    self.status = tools::export(&self.chats[i].ws(), &dest).map_or_else(|e| format!("Ekspor gagal: {e}"), |_| "Diekspor".into());
                                }
                            }
                            let label = "Hapus";
                            if ui.add_enabled(self.reply.is_none(), egui::Button::new(label)).clicked() {
                                self.confirm_delete = !self.confirm_delete;
                            }
                        });
                    }
                });
            }
        });
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Pengaturan");
        let section = |ui: &mut egui::Ui, title: &str, color: Color32, body: &mut dyn FnMut(&mut egui::Ui)| {
            card(Color32::WHITE).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(title).size(17.0).strong().color(color));
                body(ui);
            });
        };
        let busy = self.reply.is_some();
        let progress = self.progress.lock().unwrap().clone();
        let downloading = progress.starts_with("Mengunduh");
        let mut changed = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            section(ui, "Model Gemma", VIOLET, &mut |ui| {
                for (id, size) in [("E2B", "lebih ringan"), ("E4B", "lebih pintar")] {
                    ui.horizontal(|ui| {
                        ui.label(format!("Gemma 4 {id}, {size}"));
                        if model::files(id).iter().all(|f| f.is_file()) {
                            let active = self.cfg["model"] == id;
                            if ui.add_enabled(!active && !busy, egui::Button::new(if active { "Aktif ✔" } else { "Pakai" })).clicked() {
                                self.cfg["model"] = id.into();
                                changed = true;
                            }
                            if ui.add_enabled(!busy && !downloading, egui::Button::new("Hapus")).clicked() {
                                self.stop_server();
                                for f in model::files(id) { let _ = fs::remove_file(f); }
                            }
                        } else if ui.add_enabled(!downloading, primary("Unduh", VIOLET)).clicked() {
                            self.cancel = Default::default();
                            *self.progress.lock().unwrap() = format!("Mengunduh {id}…");
                            model::download(id, self.progress.clone(), self.cancel.clone());
                        }
                    });
                }
                ui.label(&progress);
                if downloading && ui.button("Batalkan unduhan").clicked() { self.cancel.store(true, Ordering::Relaxed); }
                if ui.add_enabled(!busy, egui::Button::new("Pakai file .gguf sendiri")).clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("GGUF", &["gguf"]).pick_file() {
                        self.cfg["custom"] = f.to_string_lossy().as_ref().into();
                        self.cfg["model"] = "custom".into();
                        changed = true;
                    }
                }
            });
            section(ui, "Mesin", Color32::from_rgb(79, 70, 229), &mut |ui| {
                ui.label(format!("llama-server: {}", self.get("server")));
                if ui.add_enabled(!busy, egui::Button::new("Pilih llama-server")).clicked() {
                    if let Some(f) = rfd::FileDialog::new().pick_file() {
                        self.cfg["server"] = f.to_string_lossy().as_ref().into();
                        changed = true;
                    }
                }
                for (key, label) in [("gpu", "Pakai GPU"), ("js", "Izinkan alat JavaScript")] {
                    let mut on = self.cfg[key] == true;
                    if ui.add_enabled(!busy, egui::Checkbox::new(&mut on, label)).changed() {
                        self.cfg[key] = on.into();
                        changed = true;
                    }
                }
            });
            section(ui, "Ingatan antar-chat", PINK, &mut |ui| {
                let mut memory = self.get("memory");
                if ui.add(egui::TextEdit::multiline(&mut memory).desired_width(f32::INFINITY)).changed() {
                    self.cfg["memory"] = memory.into();
                    self.persist();
                }
            });
        });
        if changed {
            self.stop_server();
            self.persist();
        }
    }

    fn chat_view(&mut self, ui: &mut egui::Ui, t: f32) {
        if self.chats[self.current].msgs.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(20.0 + (1.0 - t) * 40.0);
                orb(ui, 90.0, false);
                ui.label(RichText::new("Halo!").size(26.0).color(Color32::GRAY));
                ui.label(RichText::new("Ada yang bisa dibantu?").size(24.0).strong());
                ui.add_space(12.0);
                let cards = [("✨ Kejutkan saya", "Beri saya satu ide cerita yang mengejutkan."), ("🖼 Analisis gambar", "Jelaskan gambar ini."),
                    ("📄 Ringkas dokumen", "Ringkas dokumen yang saya unggah."), ("🔧 Cari bug", "Cari penyebab error ini:\n")];
                for (i, (title, prompt)) in cards.iter().enumerate() {
                    let size = vec2(ui.available_width().min(420.0), 48.0);
                    if ui.add(egui::Button::new(*title).fill(Color32::WHITE).corner_radius(18).min_size(size)).clicked() {
                        self.input = (*prompt).into();
                        if i == 1 || i == 2 { self.attach(if i == 1 { 1 } else { 0 }); }
                    }
                }
            });
            return;
        }
        let (mut speak, mut edit, mut again) = (None, None, false);
        let busy = self.reply.is_some();
        egui::ScrollArea::vertical().id_salt(self.chats[self.current].id).auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            let msgs = &self.chats[self.current].msgs;
            for (i, m) in msgs.iter().enumerate() {
                let text = m["content"].as_str().unwrap_or("");
                if m["role"] == "user" {
                    ui.with_layout(Layout::top_down(Align::Max), |ui| {
                        card(INK).show(ui, |ui| {
                            ui.set_max_width(ui.available_width() * 0.75);
                            ui.label(RichText::new(text).color(Color32::WHITE));
                        });
                        if !busy && ui.small_button("Edit").clicked() { edit = Some(i); }
                    });
                } else {
                    ui.horizontal_top(|ui| {
                        orb(ui, 28.0, busy && i + 1 == msgs.len());
                        ui.vertical(|ui| {
                            card(Color32::WHITE).show(ui, |ui| {
                                ui.set_max_width((ui.available_width() - 40.0).max(100.0));
                                let shown = if text.is_empty() { "_Berpikir…_" } else { text };
                                ui.push_id(i, |ui| CommonMarkViewer::new().show(ui, &mut self.cache, shown));
                            });
                            ui.horizontal(|ui| {
                                if ui.small_button("Salin").clicked() { ui.ctx().copy_text(text.into()); }
                                if ui.small_button("Bacakan").clicked() { speak = Some(text.to_string()); }
                                if ui.small_button("Stop suara").clicked() { speak = Some(String::new()); }
                                if !busy && i + 1 == msgs.len() && ui.small_button("Buat ulang").clicked() { again = true; }
                            });
                        });
                    });
                }
            }
        });
        if let Some(s) = speak {
            if s.is_empty() { self.quiet(); } else { self.speak(&s); }
        }
        let msgs = &mut self.chats[self.current].msgs;
        if let Some(i) = edit {
            self.input = msgs[i]["content"].as_str().unwrap_or("").into();
            self.image = msgs[i]["image"].as_str().map(Into::into);
            msgs.truncate(i);
            self.persist();
        } else if again {
            msgs.pop();
            self.answer();
        }
    }

    fn input_bar(&mut self, ui: &mut egui::Ui) {
        let busy = self.reply.is_some();
        ui.vertical_centered(|ui| {
            if busy && ui.add(primary("⏹ Hentikan jawaban", INK)).clicked() { self.finish("_(dihentikan)_"); }
            if !self.status.is_empty() { ui.small(&self.status); }
        });
        card(Color32::WHITE).show(ui, |ui| {
            let open = ui.ctx().animate_bool(egui::Id::new("menu"), self.menu);
            if open > 0.0 {
                ui.scope(|ui| {
                    ui.set_opacity(open);
                    ui.horizontal(|ui| {
                        for (kind, label) in ["📄 Dokumen", "🖼 Gambar", "🎵 Musik"].iter().enumerate() {
                            if ui.add(egui::Button::new(*label).min_size(vec2(110.0, 36.0 * open))).clicked() {
                                self.menu = false;
                                self.attach(kind);
                            }
                        }
                    });
                });
            }
            let edit = ui.add(egui::TextEdit::multiline(&mut self.input).hint_text("Tanya apa saja… (Shift+Enter baris baru)")
                .desired_rows(2).desired_width(f32::INFINITY).frame(false)
                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)));
            if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) { self.send(); }
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new(if self.menu { "✖" } else { "➕" })).clicked() { self.menu = !self.menu; }
                if self.image.is_some() && ui.button("🖼 gambar terlampir ✖").clicked() { self.image = None; }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!busy && !self.input.trim().is_empty(), primary("Kirim", INK)).clicked() { self.send(); }
                });
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        let downloading = self.progress.lock().unwrap().starts_with("Mengunduh");
        if self.reply.is_some() || downloading {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        // fade saat ganti layar atau saat chat pertama muncul
        let now = ctx.input(|i| i.time);
        let chat = &self.chats[self.current];
        let screen = (self.settings, chat.id * 2 + u64::from(!chat.msgs.is_empty()));
        if screen != self.screen {
            self.screen = screen;
            self.shown_at = now;
            self.confirm_delete &= !self.settings;
        }
        let t = ((now - self.shown_at) / 0.3).clamp(0.0, 1.0) as f32;
        if t < 1.0 { ctx.request_repaint(); }

        egui::SidePanel::left("side").resizable(false).exact_width(290.0).frame(egui::Frame::new().fill(SIDE).inner_margin(12))
            .show_animated(ctx, self.side, |ui| self.drawer(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(16)).show(ctx, |ui| {
            backdrop(ui);
            if ui.button("☰").clicked() { self.side = !self.side; }
            if !self.settings {
                egui::TopBottomPanel::bottom("input").frame(egui::Frame::new()).show_separator_line(false)
                    .show_inside(ui, |ui| self.input_bar(ui));
            }
            egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
                ui.set_opacity(t);
                if self.settings { self.settings_view(ui) } else { self.chat_view(ui, t) }
            });
        });
        // hapus setelah menggambar supaya indeks tidak berubah di tengah daftar
        if self.confirm_delete && self.reply.is_none() {
            egui::Window::new("Hapus chat ini?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.add(primary("Hapus", PINK)).clicked() { self.delete(); self.confirm_delete = false; }
                    if ui.button("Batal").clicked() { self.confirm_delete = false; }
                });
            });
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.persist();
        self.quiet();
        self.stop_server();
    }
}

fn main() -> eframe::Result {
    // simpan data di samping exe, kecuali sudah ada di folder kerja
    if !std::path::Path::new("data").exists() {
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
            let _ = std::env::set_current_dir(dir);
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1000.0, 720.0]).with_min_inner_size([700.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("IA Assistant", options, Box::new(|cc| {
        style::apply(&cc.egui_ctx);
        Ok(Box::new(App::load()))
    }))
}
