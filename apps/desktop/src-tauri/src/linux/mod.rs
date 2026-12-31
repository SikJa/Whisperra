//! Linux desktop services shared by the platform modules in this folder.
pub mod gnome_keys;
pub mod portal;
pub mod x11;

/// Must run before GTK starts and before any thread exists.
pub fn prepare_environment() {
    // Wayland does not let an application place, raise or make windows click-through.
    // Force X11 even if the user environment exports GDK_BACKEND=wayland.
    if std::env::var_os("GDK_BACKEND").as_deref() != Some(std::ffi::OsStr::new("x11")) {
        std::env::set_var("GDK_BACKEND", "x11");
    }
    // WebKitGTK draws blank windows with NVIDIA's driver unless this path is off.
    if std::path::Path::new("/proc/driver/nvidia").exists() && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}
