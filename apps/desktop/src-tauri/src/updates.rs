use std::sync::{atomic::{AtomicBool,AtomicUsize,Ordering},Mutex};
use std::time::{Duration,Instant};
use serde::Serialize;
use tauri::{Emitter,Manager};
use tauri_plugin_updater::{Update,UpdaterExt};

#[derive(Clone,Serialize)]
#[serde(rename_all="camelCase")]
pub struct Status {
    pub current_version:String,pub version:Option<String>,pub notes:String,
    pub phase:String,pub downloaded:u64,pub total:Option<u64>,pub error:String,
}
pub struct Updates {
    status:Mutex<Status>,available:Mutex<Option<Update>>,operation:AtomicBool,
    installing:AtomicBool,work:AtomicUsize,recovery_route:AtomicBool,
}
impl Default for Updates {
    fn default()->Self {Self {
        status:Mutex::new(Status{current_version:env!("CARGO_PKG_VERSION").into(),version:None,notes:String::new(),phase:"idle".into(),downloaded:0,total:None,error:String::new()}),
        available:Mutex::new(None),operation:AtomicBool::new(false),installing:AtomicBool::new(false),work:AtomicUsize::new(0),recovery_route:AtomicBool::new(false),
    }}
}
pub struct Work<'a>(&'a Updates);
impl Drop for Work<'_>{fn drop(&mut self){self.0.work.fetch_sub(1,Ordering::SeqCst);}}
fn enter(state:&Updates)->Result<Work<'_>,String>{
    if state.installing.load(Ordering::SeqCst){return Err("Whispera se está actualizando. Esperá a que vuelva a abrirse.".into());}
    state.work.fetch_add(1,Ordering::SeqCst);
    let guard=Work(state);
    if state.installing.load(Ordering::SeqCst){return Err("Whispera se está actualizando. Esperá a que vuelva a abrirse.".into());}
    Ok(guard)
}
pub fn work(app:&tauri::AppHandle)->Result<Work<'_>,String>{enter(app.state::<Updates>().inner())}
fn snapshot(app:&tauri::AppHandle)->Status {app.state::<Updates>().status.lock().unwrap_or_else(|e|e.into_inner()).clone()}
fn change(app:&tauri::AppHandle,apply:impl FnOnce(&mut Status)) {
    let state=app.state::<Updates>();
    let value={let mut s=state.status.lock().unwrap_or_else(|e|e.into_inner());apply(&mut s);s.clone()};
    let _=app.emit_to("main","updater-status",value);
}
struct Operation<'a>(&'a AtomicBool);
impl Drop for Operation<'_>{fn drop(&mut self){self.0.store(false,Ordering::SeqCst);}}
fn operation(flag:&AtomicBool)->Result<Operation<'_>,String>{
    flag.compare_exchange(false,true,Ordering::SeqCst,Ordering::SeqCst).map_err(|_|"Ya hay una consulta o actualización en curso")?;
    Ok(Operation(flag))
}
/// The repository was renamed from SikJa/Whispera to SikJa/Whisperra; GitHub redirects the old
/// name. Every build up to 0.2.50 accepts only the first prefix, so published manifests keep it
/// (`scripts/publish-release.mjs`); both names belong to the same repository.
const SOURCES:[&str;2]=["https://github.com/SikJa/Whispera/releases/download/","https://github.com/SikJa/Whisperra/releases/download/"];
fn trusted(url:&str)->bool {SOURCES.iter().any(|source|url.starts_with(source))}
const UNTRUSTED:&str="La actualización publicada no apunta al repositorio de Whisperra. Descargala desde la página de versiones.";
/// Message for the panel: a rejected release is not a connection problem.
fn failure(error:&str)->&str {if error==UNTRUSTED{UNTRUSTED}else{"No se pudo conectar con GitHub. Whispera volverá a intentarlo automáticamente."}}

/// Version waiting to be installed, shown in the tray menu.
pub fn available_version(app:&tauri::AppHandle)->Option<String>{let s=snapshot(app);if s.phase=="available"{s.version}else{None}}
#[tauri::command]
pub fn updater_status(app:tauri::AppHandle)->Status {snapshot(&app)}

#[tauri::command]
pub async fn updater_check(app:tauri::AppHandle)->Result<Status,String> {
    check(app,true).await
}
async fn fetch_update(app:&tauri::AppHandle)->Result<Option<Update>,String>{
    let preferred=app.state::<Updates>().recovery_route.load(Ordering::Relaxed);
    let mut last=String::new();
    for recovery in [preferred,!preferred]{
        let routes=if recovery{match crate::update_transport::recovery_routes().await{Ok(routes)=>routes,Err(e)=>{last=e;continue;}}}else{vec![]};
        let exit_app=app.clone();
        let builder=app.updater_builder().timeout(Duration::from_secs(20))
            .on_before_exit(move||{
                crate::engine::shutdown(&exit_app);
                #[cfg(windows)]
                crate::lifecycle::clean_exit();
            });
        #[cfg(windows)]
        let builder={
            let exe=std::env::current_exe().map_err(|e|e.to_string())?;
            let directory=exe.parent().ok_or("No se pudo localizar la aplicación")?;
            builder.installer_arg(format!("/D={}",directory.display()))
        };
        match crate::update_transport::configure(builder,routes).build().map_err(|e|e.to_string())?.check().await{
            Ok(update)=>{
                if let Some(ref u)=update{if !trusted(u.download_url.as_str()){return Err(UNTRUSTED.into());}}
                app.state::<Updates>().recovery_route.store(recovery,Ordering::Relaxed);
                return Ok(update);
            },
            Err(e)=>last=format!("{e:?}"),
        }
    }
    Err(last)
}
async fn check(app:tauri::AppHandle,manual:bool)->Result<Status,String> {
    let state=app.state::<Updates>();let _operation=operation(&state.operation)?;
    change(&app,|s|{if manual||s.version.is_none(){s.phase="checking".into();}s.error.clear();});
    let own=fetch_update(&app).await;
    let result:Result<Status,String>=async {
        let update=own?;
        change(&app,|s|{s.version=update.as_ref().map(|u|u.version.clone());s.notes=update.as_ref().and_then(|u|u.body.clone()).unwrap_or_default();s.phase=if update.is_some(){"available"}else{"current"}.into();s.downloaded=0;s.total=None;});
        *state.available.lock().map_err(|_|"Actualizador ocupado")?=update;
        // Automatic checks run every few minutes; log them only when something changed.
        if manual||snapshot(&app).version.is_some() {
            let _=app.state::<crate::storage::Store>().event(if snapshot(&app).version.is_some(){"Actualizaciones: nueva versión detectada"}else{"Actualizaciones: consulta completada, sin versiones nuevas"});
        }
        Ok(snapshot(&app))
    }.await;
    if let Err(ref e)=result {
        let _=app.state::<crate::storage::Store>().event(&format!("Consulta de actualización: {e}"));
        change(&app,|s|{s.phase=if s.version.is_some(){"available"}else{"error"}.into();s.error=failure(e).into();});
        return Err(snapshot(&app).error);
    }
    result
}
// Releases ship a few times a day at most; polling GitHub every 5 minutes only
// kept the network and the profile log busy. Failures still retry quickly.
fn retry_delay(failures:u32)->Duration {
    Duration::from_secs(match failures {0=>1800,1=>30,2=>60,3=>120,_=>300})
}
fn idle(app:&tauri::AppHandle)->Result<(),String> {
    let engine=app.state::<crate::engine::Engine>();
    if app.state::<crate::replay::Replay>().exporting.load(Ordering::SeqCst) || app.state::<crate::video_trim::Editors>().busy.load(Ordering::SeqCst) || crate::health::busy(&engine.recorder.snapshot().phase)||engine.processing.load(Ordering::SeqCst)||crate::screen::busy(app)||app.state::<Updates>().work.load(Ordering::SeqCst)>0 {
        return Err("Terminá el dictado, la transcripción o la captura antes de actualizar. Tu trabajo sigue abierto.".into());
    }
    Ok(())
}
#[tauri::command]
pub async fn updater_install(app:tauri::AppHandle,window:tauri::WebviewWindow)->Result<(),String>{
    if window.label()!="main"{return Err("Abrí Configuración para actualizar".into());}
    let state=app.state::<Updates>();let _operation=operation(&state.operation)?;
    idle(&app)?;
    let mut update=state.available.lock().map_err(|_|"Actualizador ocupado")?.clone().ok_or("Buscá una actualización primero")?;
    update.timeout=Some(Duration::from_secs(600));
    change(&app,|s|{s.phase="downloading".into();s.error.clear();s.downloaded=0;s.total=None;});
    let result=async {
        let mut retry=false;
        let bytes=loop {
            let mut downloaded=0u64;let mut last=Instant::now()-Duration::from_secs(1);
            update.timeout=Some(Duration::from_secs(600));
            let result=update.download(|chunk,total|{
                downloaded+=chunk as u64;
                if last.elapsed()>=Duration::from_millis(150){last=Instant::now();change(&app,|s|{s.downloaded=downloaded;s.total=total;});}
            },||{change(&app,|s|{s.phase="verifying".into();});}).await;
            match result {
                Ok(bytes)=>break bytes,
                Err(_) if !retry=>{
                    retry=true;
                    state.recovery_route.store(true,Ordering::Relaxed);
                    update=fetch_update(&app).await?.ok_or("La versión disponible cambió. Volvé a buscar actualizaciones.")?;
                    change(&app,|s|{s.phase="downloading".into();s.downloaded=0;s.total=None;});
                },
                Err(e)=>return Err(format!("No se pudo descargar o verificar la actualización: {e}")),
            }
        };
        let handle=app.clone();
        tauri::async_runtime::spawn_blocking(move||{
            let state=handle.state::<Updates>();
            state.installing.store(true,Ordering::SeqCst);
            let _reset=Operation(&state.installing);
            idle(&handle)?;
            // Backup committed SQLite pages, including WAL, before the installer starts.
            let path=crate::profile::database_path()?;
            let backup_dir=path.parent().ok_or("Perfil no disponible")?.join("update-backups");
            std::fs::create_dir_all(&backup_dir).map_err(|e|e.to_string())?;
            let backup=backup_dir.join(format!("before-{}-{}.sqlite",update.version,chrono::Utc::now().format("%Y%m%d-%H%M%S")));
            handle.state::<crate::storage::Store>().0.lock().map_err(|_|"Configuración ocupada")?.backup(rusqlite::DatabaseName::Main,&backup,None).map_err(|e|format!("No se pudo respaldar la configuración: {e}"))?;
            prune_backups(&backup_dir,5);
            change(&handle,|s|{s.phase="installing".into();s.downloaded=bytes.len() as u64;s.total=Some(bytes.len() as u64);});
            crate::replay::stop(&handle);
            // Persist reopen flag before installing so the updated instance opens Settings on startup.
            let _=handle.state::<crate::storage::Store>().put("reopen_settings_after_update",&true);
            if let Err(e)=update.install(bytes){
                let _=handle.state::<crate::storage::Store>().put("reopen_settings_after_update",&false);
                return Err(format!("No se pudo iniciar la instalación: {e}"));
            }
            #[cfg(target_os="macos")]
            {
                let bundle=app_bundle_path();
                if let Some(ref app_bundle)=bundle{
                    fix_bundle_permissions(app_bundle);
                }
                crate::engine::shutdown(&handle);
                crate::lifecycle::clean_exit();
                tauri_plugin_single_instance::destroy(&handle);
                if let Some(ref app_bundle)=bundle{
                    if spawn_macos_relaunch(app_bundle).is_ok(){
                        handle.exit(0);
                        return Ok(());
                    }
                }
                handle.restart();
            }
            #[cfg(not(target_os="macos"))]
            Ok(())
        }).await.map_err(|e|e.to_string())?
    }.await;
    if let Err(ref e)=result {change(&app,|s|{s.phase="available".into();s.error=e.clone();});}
    result
}
#[cfg(target_os="macos")]
fn app_bundle_path()->Option<std::path::PathBuf>{
    std::env::current_exe().ok().and_then(|exe|{
        exe.ancestors()
            .find(|p|p.extension().and_then(|e|e.to_str())==Some("app"))
            .map(|p|p.to_path_buf())
    })
}
#[cfg(target_os="macos")]
fn fix_bundle_permissions(bundle:&std::path::Path){
    use std::os::unix::fs::PermissionsExt;
    for path in [bundle.to_path_buf(),bundle.join("Contents"),bundle.join("Contents/MacOS")]{
        if let Ok(meta)=std::fs::metadata(&path){
            if (meta.permissions().mode()&0o777)==0o700{
                let _=std::fs::set_permissions(&path,std::fs::Permissions::from_mode(0o755));
            }
        }
    }
}
#[cfg(target_os="macos")]
fn spawn_macos_relaunch(bundle:&std::path::Path)->std::io::Result<()>{
    use std::os::unix::process::CommandExt;
    use std::process::{Command,Stdio};
    unsafe extern "C" {
        fn setsid()->std::ffi::c_int;
    }
    let pid=std::process::id().to_string();
    let mut cmd=Command::new("/bin/sh");
    cmd.args([
        "-c",
        "pid=\"$1\"; app=\"$2\"; i=0; while [ \"$i\" -lt 20 ] && /bin/kill -0 \"$pid\" 2>/dev/null; do /bin/sleep 0.1; i=$((i + 1)); done; exec /usr/bin/open -n \"$app\" --args --settings",
        "whispera-relaunch",
    ])
    .arg(&pid)
    .arg(bundle)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    unsafe{
        cmd.pre_exec(||{
            let _=setsid();
            Ok(())
        });
    }
    cmd.spawn().map(|_|())
}
// Every installed release leaves a full profile copy; keep only the newest ones.
fn prune_backups(directory:&std::path::Path,keep:usize){
    let Ok(entries)=std::fs::read_dir(directory) else{return};
    let mut backups:Vec<_>=entries.flatten().map(|e|e.path())
        .filter(|p|p.is_file()&&p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("before-")&&n.ends_with(".sqlite")))
        .filter_map(|p|Some((std::fs::metadata(&p).and_then(|m|m.modified()).ok()?,p))).collect();
    backups.sort_by(|a,b|b.0.cmp(&a.0));
    for (_,path) in backups.into_iter().skip(keep){let _=std::fs::remove_file(path);}
}
pub fn start(app:&tauri::AppHandle){
    let app=app.clone();
    tauri::async_runtime::spawn(async move{
        tokio::time::sleep(Duration::from_secs(8)).await;
        let mut failures=0u32;
        loop {
            // Whispera lives in the tray: a new version is announced by the
            // sidebar badge and the tray menu, never by opening a window.
            if check(app.clone(),false).await.is_ok() {failures=0;} else {failures=failures.saturating_add(1);}
            tokio::time::sleep(retry_delay(failures)).await;
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "CI: verifies a built updater archive without launching or installing it"]
    fn built_archive_has_a_valid_repository_signature() {
        use base64::Engine;
        let archive=std::env::var("WHISPERA_VERIFY_ARCHIVE").expect("Set WHISPERA_VERIFY_ARCHIVE to the built archive");
        let bytes=std::fs::read(&archive).unwrap();
        let encoded=std::fs::read_to_string(format!("{archive}.sig")).unwrap();
        let config:serde_json::Value=serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let decode=|text:&str|String::from_utf8(base64::engine::general_purpose::STANDARD.decode(text.trim()).unwrap()).unwrap();
        let key=minisign_verify::PublicKey::decode(&decode(config["plugins"]["updater"]["pubkey"].as_str().unwrap())).unwrap();
        let signature=minisign_verify::Signature::decode(&decode(&encoded)).unwrap();
        key.verify(&bytes,&signature,false).expect("Archive must be signed by SikJa/Whispera");
        assert!(bytes.len()>1_000_000,"A release archive must contain the complete app");
    }
    #[test]
    #[ignore = "Downloads and verifies the public GitHub installer; never installs it"]
    fn live_github_recovery_download_verifies_signature(){
        let config:serde_json::Value=serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut context=tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert("updater".into(),config["plugins"]["updater"].clone());
        let app=tauri::test::mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(context).unwrap();
        tauri::async_runtime::block_on(async{
            let routes=crate::update_transport::recovery_routes().await.unwrap();
            let builder=app.updater_builder().version_comparator(|_,_|true).timeout(Duration::from_secs(120));
            let update=crate::update_transport::configure(builder,routes).build().unwrap().check().await.unwrap().unwrap();
            assert!(trusted(update.download_url.as_str()));
            let bytes=update.download(|_,_|{},||{}).await.unwrap();
            assert!(bytes.starts_with(b"MZ")&&bytes.len()>1_000_000);
            println!("GitHub {}: {} signed installer bytes verified; no installation performed",update.version,bytes.len());
        });
    }
    #[test]
    fn update_backups_keep_only_the_newest_profiles(){
        let dir=std::env::temp_dir().join(format!("whispera-backups-{}",uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        for i in 0..8 {std::fs::write(dir.join(format!("before-0.2.{i}-x.sqlite")),b"db").unwrap();std::thread::sleep(Duration::from_millis(20));}
        std::fs::write(dir.join("notes.txt"),b"keep").unwrap();
        prune_backups(&dir,5);
        let mut names:Vec<_>=std::fs::read_dir(&dir).unwrap().flatten().map(|e|e.file_name().into_string().unwrap()).collect();names.sort();
        assert_eq!(names,["before-0.2.3-x.sqlite","before-0.2.4-x.sqlite","before-0.2.5-x.sqlite","before-0.2.6-x.sqlite","before-0.2.7-x.sqlite","notes.txt"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]fn failed_checks_retry_soon_and_success_restores_normal_interval(){assert_eq!(retry_delay(0).as_secs(),1800);assert_eq!(retry_delay(1).as_secs(),30);assert_eq!(retry_delay(2).as_secs(),60);assert_eq!(retry_delay(3).as_secs(),120);assert_eq!(retry_delay(99).as_secs(),300);}
    #[test]fn new_work_cannot_race_with_installation(){let state=Updates::default();let guard=enter(&state).unwrap();state.installing.store(true,Ordering::SeqCst);assert!(enter(&state).is_err());assert_eq!(state.work.load(Ordering::SeqCst),1);drop(guard);assert_eq!(state.work.load(Ordering::SeqCst),0);state.installing.store(false,Ordering::SeqCst);assert!(enter(&state).is_ok());}
    #[test]fn a_rejected_release_is_not_reported_as_a_connection_problem(){assert_eq!(failure(UNTRUSTED),UNTRUSTED);assert!(failure("dns error").contains("conectar"));}
    #[test]fn releases_only_come_from_this_repository(){for u in ["https://github.com/SikJa/Whispera/releases/download/v0.2.15/Whispera.exe","https://github.com/SikJa/Whisperra/releases/download/v0.2.50/Whispera_0.2.50_x64-setup.exe"]{assert!(trusted(u));}for u in ["https://github.com/SikJa/Whisperra-otra/releases/download/x","https://github.com/SikJa/Whisperra/raw/main/x","http://github.com/kazu00001/Whispera-K/releases/download/x", "https://github.com.evil.test/kazu00001/Whispera-K/releases/download/x","https://github.com/another/repo/releases/download/x"]{assert!(!trusted(u));}}
    #[test]
    fn native_updater_download_accepts_signed_bytes_and_rejects_tampering() {
        use std::io::{Read,Write};
        const PAYLOAD:&[u8]=include_bytes!("../tests/updater/payload.txt");
        for corrupt in [false,true] {
            let server=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address=server.local_addr().unwrap();
            let url=format!("http://{address}/latest.json");
            let worker=std::thread::spawn(move||{
                for socket in server.incoming().take(2) {
                    let mut socket=socket.unwrap();socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                    let mut request=[0;4096];let n=socket.read(&mut request).unwrap();
                    let manifest=String::from_utf8_lossy(&request[..n]).starts_with("GET /latest.json ");
                    let target=format!("{}-{}",if cfg!(target_os="macos"){"darwin"}else{std::env::consts::OS},std::env::consts::ARCH);
                    let mut bytes=if manifest {serde_json::to_vec(&serde_json::json!({"version":"9999.0.0","platforms":{target:{"url":format!("http://{address}/payload"),"signature":include_str!("../tests/updater/payload.txt.sig").trim()}}})).unwrap()}else{PAYLOAD.to_vec()};
                    if corrupt&&!manifest{bytes[0]^=1;}
                    write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {}\r\nConnection: close\r\n\r\n",bytes.len(),if manifest{"application/json"}else{"application/octet-stream"}).unwrap();
                    socket.write_all(&bytes).unwrap();
                }
            });
            let config:serde_json::Value=serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
            let mut context=tauri::test::mock_context(tauri::test::noop_assets());
            let mut fixture_config=config["plugins"]["updater"].clone();
            // This test alone serves signed fixtures over loopback HTTP, including in release builds.
            fixture_config["dangerousInsecureTransportProtocol"]=serde_json::Value::Bool(true);
            context.config_mut().plugins.0.insert("updater".into(),fixture_config);
            let app=tauri::test::mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(context).unwrap();
            tauri::async_runtime::block_on(async {
                let update=app.updater_builder().pubkey(config["plugins"]["updater"]["pubkey"].as_str().unwrap()).no_proxy().timeout(Duration::from_secs(10)).endpoints(vec![url.parse().unwrap()]).unwrap().build().unwrap().check().await.unwrap().unwrap();
                let downloaded=update.download(|_,_|{},||{}).await;
                if corrupt {assert!(downloaded.is_err(),"modified signed payload must be rejected");}
                else {assert_eq!(downloaded.unwrap(),PAYLOAD);}
            });
            worker.join().unwrap();
        }
    }
}
