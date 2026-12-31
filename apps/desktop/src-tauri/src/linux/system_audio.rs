//! Mutes the outputs that were sounding and remembers which ones, so a crash can restore them.
use std::{path::Path, process::Command, sync::Mutex};

static GATE: Mutex<()> = Mutex::new(());

fn pactl(args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("pactl").env("LC_ALL", "C").args(args).output()
        .map_err(|e| format!("No se pudo controlar el sonido con pactl (paquete pulseaudio-utils): {e}"))?;
    if output.status.success() { Ok(output.stdout) } else { Err("El servidor de sonido no aplicó el cambio".into()) }
}
fn audible(json: &[u8]) -> Result<Vec<String>, String> {
    let sinks: Vec<serde_json::Value> = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    Ok(sinks.iter().filter(|s| s["mute"] == false).filter_map(|s| s["name"].as_str().map(str::to_owned)).collect())
}
fn set(name: &str, mute: bool) -> Result<(), String> { pactl(&["set-sink-mute", name, if mute { "1" } else { "0" }]).map(|_| ()) }

pub fn mute(path: &Path) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Sonido del sistema ocupado")?;
    if path.exists() { return Err("Hay una restauración de sonido pendiente".into()); }
    let sinks = audible(&pactl(&["-f", "json", "list", "sinks"])?)?;
    if sinks.is_empty() { return Ok(()); }
    crate::audio::write_new(path, &serde_json::to_vec(&sinks).map_err(|e| e.to_string())?)?;
    for sink in &sinks {
        if let Err(error) = set(sink, true) { restore_locked(path)?; return Err(error); }
    }
    Ok(())
}
pub fn restore(path: &Path) -> Result<(), String> {
    let _guard = GATE.lock().map_err(|_| "Sonido del sistema ocupado")?;
    restore_locked(path)
}
fn restore_locked(path: &Path) -> Result<(), String> {
    if !path.exists() { return Ok(()); }
    let sinks: Vec<String> = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Registro de audio no legible; no se modificaron dispositivos: {e}"))?;
    let pending: Vec<_> = sinks.into_iter().filter(|sink| set(sink, false).is_err()).collect();
    if pending.is_empty() { return std::fs::remove_file(path).map_err(|e| e.to_string()); }
    // An unplugged output stays recorded until it comes back.
    std::fs::write(path, serde_json::to_vec(&pending).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Err("Una salida de audio está desconectada. Su restauración quedó pendiente hasta reconectarla".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_outputs_that_were_sounding_are_recorded() {
        let json = br#"[{"name":"hdmi","mute":true},{"name":"usb","mute":false}]"#;
        assert_eq!(super::audible(json).unwrap(), ["usb"]);
        assert!(super::audible(b"no").is_err());
    }
}
