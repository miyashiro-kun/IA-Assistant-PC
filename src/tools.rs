use boa_engine::{Context, Source};
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

pub fn spec() -> Value {
    let f = |name: &str, desc: &str, arg: &str| {
        let mut props = json!({});
        if !arg.is_empty() {
            props[arg] = json!({"type": "string"});
        }
        json!({"type": "function", "function": {"name": name, "description": desc,
            "parameters": {"type": "object", "properties": props}}})
    };
    json!([
        f("run_js", "Run JavaScript, returns the last value", "code"),
        f("list_files", "List uploaded files", ""),
        f("read_file", "Read an uploaded file", "path"),
    ])
}

pub fn run(name: &str, args: &Value, ws: &Path) -> String {
    match name {
        // boa tidak punya akses file atau jaringan; batasi loop dan rekursi
        "run_js" => {
            let mut c = Context::default();
            c.runtime_limits_mut().set_loop_iteration_limit(1_000_000);
            c.runtime_limits_mut().set_recursion_limit(256);
            match c.eval(Source::from_bytes(args["code"].as_str().unwrap_or(""))) {
                Ok(v) => v.display().to_string(),
                Err(e) => format!("Error: {e}"),
            }
        }
        "list_files" => {
            let mut out = Vec::new();
            let mut stack = vec![ws.to_path_buf()];
            while let Some(d) = stack.pop() {
                for e in fs::read_dir(d).into_iter().flatten().flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if let Ok(r) = p.strip_prefix(ws) {
                        out.push(r.display().to_string());
                    }
                }
            }
            out.truncate(200);
            out.join("\n")
        }
        "read_file" => {
            let path = ws.join(args["path"].as_str().unwrap_or(""));
            match (path.canonicalize(), ws.canonicalize()) {
                (Ok(p), Ok(root)) if p.starts_with(&root) => fs::read_to_string(p)
                    .map(|s| s.chars().take(6000).collect())
                    .unwrap_or_else(|e| format!("Error: {e}")),
                _ => "Error: path ditolak".into(),
            }
        }
        _ => "Error: alat tidak dikenal".into(),
    }
}

pub fn import(file: &Path, ws: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(ws)?;
    if file.extension().is_none_or(|e| !e.eq_ignore_ascii_case("zip")) {
        fs::copy(file, ws.join(file.file_name().ok_or("nama file kosong")?))?;
        return Ok(());
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(file)?)?;
    if zip.len() > 500 {
        return Err("Terlalu banyak file".into());
    }
    let mut total = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        // enclosed_name menolak path yang keluar folder (zip slip)
        let Some(name) = entry.enclosed_name() else { continue };
        if entry.is_dir() {
            continue;
        }
        let mut data = Vec::new();
        entry.take(20_000_001 - total).read_to_end(&mut data)?;
        total += data.len() as u64;
        if total > 20_000_000 {
            return Err("Isi ZIP terlalu besar".into());
        }
        let out = ws.join(name);
        fs::create_dir_all(out.parent().ok_or("path")?)?;
        fs::write(out, data)?;
    }
    Ok(())
}
