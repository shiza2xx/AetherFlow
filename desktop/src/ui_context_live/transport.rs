//! Opt-in local transport for fresh context and separately authorized camera presets.
use super::{editor_open::Command as EditorOpen,camera::Command, module_panel::{OpenMaterialEditor,OpenModule}, navigation::OpenScreen, playback::Command as PlaybackCommand, scene_part::SelectPart, delivery::{Recover,Issue},export_cancel::Command as ExportCancel};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const REQUEST_MAX: usize = 1024;
const MANAGED_MODULE_REQUEST_MAX: usize = 1536;
const REPLY_MAX: usize = 16 * 1024;
const REQUEST_TIME: Duration = Duration::from_millis(800);
const CAMERA_TIME: Duration = Duration::from_secs(4);
const CLIENT_TIME: Duration = Duration::from_millis(1100);
const IDLE: Duration = Duration::from_millis(20);

pub const NOT_LIVE: &str = "The exact project window did not acknowledge a live UI context request.";
type R<T> = Result<T, &'static str>;

#[derive(Clone, Copy)]
pub struct Capability {
    port: u16,
    proof: Uuid,
}
impl Capability {
    pub fn from_settings(port: u16, proof: &str) -> Option<Self> {
        let id = Uuid::parse_str(proof).ok()?;
        (port != 0 && !id.is_nil() && proof == id.hyphenated().to_string())
            .then_some(Self { port, proof: id })
    }

    pub fn values(self) -> (u16, String) {
        (self.port, self.proof.to_string())
    }

    fn address(self) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port)
    }

    pub fn request(self, project: &str, scope_tag: [u8; 32]) -> R<serde_json::Value> {
        self.call(project, scope_tag, None, None, None)
    }

    pub fn camera(self, project: &str, scope_tag: [u8; 32], action: Command) -> R<serde_json::Value> {
        self.call(project, scope_tag, Some(action), None, None)
    }

    pub fn navigate(self, project: &str, scope_tag: [u8; 32], action: OpenScreen) -> R<serde_json::Value> {
        self.call(project, scope_tag, None, Some(Navigation::Screen(action)), None)
    }

    pub fn open_module(self, project: &str, scope_tag: [u8; 32], action: OpenModule) -> R<serde_json::Value> {
        self.call(project, scope_tag, None, Some(Navigation::Module(action)), None)
    }

    pub fn open_material_editor(self, project:&str, scope_tag:[u8;32], action:OpenMaterialEditor)
        -> R<serde_json::Value> {
        self.call(project,scope_tag,None,Some(Navigation::MaterialEditor(action)),None)
    }

    pub fn issue_delivery(self,project:&str,scope_tag:[u8;32],command:Issue) -> R<serde_json::Value> {
        self.call(project,scope_tag,None,Some(Navigation::DeliveryIssue(command)),None)
    }

    pub fn offer_export_cancel(self,project:&str,scope_tag:[u8;32],command:ExportCancel) -> R<serde_json::Value> {
        self.call(project,scope_tag,None,Some(Navigation::ExportCancel(command)),None)
    }

    pub fn offer_editor_open(self,project:&str,scope_tag:[u8;32],command:EditorOpen)->R<serde_json::Value>{
        self.call(project,scope_tag,None,Some(Navigation::EditorOpen(command)),None)
    }

    pub fn recover_delivery(self,project:&str,scope_tag:[u8;32],command:Recover) -> R<serde_json::Value> {
        self.call(project,scope_tag,None,Some(Navigation::Delivery(command)),None)
    }

    pub fn select_part(self, project:&str, scope_tag:[u8;32], command:SelectPart) -> R<serde_json::Value> {
        self.call(project,scope_tag,None,Some(Navigation::Part(command)),None)
    }

    pub fn playback(self, project: &str, scope_tag: [u8; 32], action: PlaybackCommand) -> R<serde_json::Value> {
        self.call(project,scope_tag,None,None,Some(action))
    }

    fn call(self, project: &str, scope_tag: [u8; 32], camera: Option<Command>, navigation: Option<Navigation>, playback: Option<PlaybackCommand>) -> R<serde_json::Value> {
        if project.is_empty() || project.len() > 96 {
            return Err(NOT_LIVE);
        }
        let wait = if camera.is_some() || navigation.is_some() || playback.is_some() { CAMERA_TIME + Duration::from_millis(300) } else { CLIENT_TIME };
        let deadline = Instant::now() + wait;
        let addr = self.address().into();
        let mut io = TcpStream::connect_timeout(&addr, CLIENT_TIME).map_err(|_| NOT_LIVE)?;
        let identity = Uuid::new_v4();
        let mac = request_mac(self.proof, identity, project, &scope_tag, camera.as_ref(), navigation.as_ref(), playback.as_ref())?;
        let schema = if playback.is_some() { 5 } else if navigation.is_some() { 4 } else if camera.is_some() { 3 } else { 2 };
        let request = WireRequest { schema, identity, project: project.into(), scope_tag, mac, camera, navigation, playback };
        write_value(&mut io, &request, request.limit(), deadline)?;
        let response: Reply = read_value(&mut io, REPLY_MAX, deadline)?;
        let expected = reply_mac(self.proof, identity, &scope_tag, &response.context)?;
        if response.identity != identity || !equal_mac(&response.mac, &expected)
            || response.context.as_ref().and_then(|v| v["projectId"].as_str()) != Some(project)
        {
            return Err(NOT_LIVE);
        }
        response.context.ok_or(NOT_LIVE)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Navigation {
    Screen(OpenScreen),
    Module(OpenModule),
    MaterialEditor(OpenMaterialEditor),
    Part(SelectPart),
    Delivery(Recover),
    DeliveryIssue(Issue),
    ExportCancel(ExportCancel),
    EditorOpen(EditorOpen),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRequest {
    schema: u32,
    identity: Uuid,
    project: String,
    scope_tag: [u8; 32],
    mac: [u8; 32],
    #[serde(default, skip_serializing_if="Option::is_none")]
    camera: Option<Command>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    navigation: Option<Navigation>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    playback: Option<PlaybackCommand>,
}

impl WireRequest {
    fn limit(&self) -> usize {
        if self.schema == 4 && (matches!(&self.navigation, Some(Navigation::Module(cmd)) if cmd.managed.is_some())
            || matches!(&self.navigation, Some(Navigation::MaterialEditor(_)))) {
            MANAGED_MODULE_REQUEST_MAX
        } else {
            REQUEST_MAX
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    identity: Uuid,
    context: Option<serde_json::Value>,
    mac: [u8; 32],
}

/// Root is canonical from projects::inspect_project, not caller text. A copied
/// project retaining an ID cannot alias another process' canonical directory.
pub fn scope_tag(root: &Path, project: &str) -> [u8; 32] {
    let path = root.as_os_str().as_encoded_bytes();
    let mut digest = Sha256::new();
    digest.update(b"AetherFlow exact Project UI scope v2");
    digest.update((path.len() as u64).to_be_bytes());
    digest.update(path);
    digest.update((project.len() as u64).to_be_bytes());
    digest.update(project.as_bytes());
    digest.finalize().into()
}

// HMAC-SHA256 with a fixed 128-bit random UUID proof. Neither this key nor
// a reusable proof goes over the socket; an unrelated service that reuses a
// released loopback port cannot make a former configuration report "live".
fn mac(proof: Uuid, domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut inner_key = [0x36; 64];
    let mut outer_key = [0x5c; 64];
    for (i,key_byte) in proof.as_bytes().iter().enumerate() {
        inner_key[i] ^= key_byte;
        outer_key[i] ^= key_byte;
    }
    let mut inner = Sha256::new();
    inner.update(inner_key);
    inner.update(domain);
    for part in parts {
        inner.update((part.len() as u64).to_be_bytes());
        inner.update(part);
    }
    let mut outer = Sha256::new();
    outer.update(outer_key);
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn equal_mac(x: &[u8; 32], y: &[u8; 32]) -> bool {
    x.iter().zip(y).fold(0, |diff,(a,b)| diff | (a^b)) == 0
}

fn challenge_mac(proof: Uuid, identity: Uuid, project: &str, tag: &[u8; 32]) -> [u8; 32] {
    mac(proof, b"AetherFlow Live UI challenge v2", &[identity.as_bytes(),project.as_bytes(),tag])
}

fn request_mac(proof: Uuid, identity: Uuid, project: &str, tag: &[u8; 32],
               camera: Option<&Command>, navigation: Option<&Navigation>, playback: Option<&PlaybackCommand>) -> R<[u8; 32]> {
    if let Some(action) = playback {
        if camera.is_some() || navigation.is_some() { return Err(NOT_LIVE); }
        let packed = serde_json::to_vec(action).map_err(|_| NOT_LIVE)?;
        return Ok(mac(proof,b"AetherFlow exact model playback v5",
            &[identity.as_bytes(),project.as_bytes(),tag,&packed]));
    }
    if let Some(nav) = navigation {
        if camera.is_some() { return Err(NOT_LIVE); }
        let packed = serde_json::to_vec(nav).map_err(|_| NOT_LIVE)?;
        Ok(mac(proof, b"AetherFlow exact screen navigation v4",
               &[identity.as_bytes(), project.as_bytes(), tag, &packed]))
    } else if let Some(camera) = camera {
        let packed = serde_json::to_vec(camera).map_err(|_| NOT_LIVE)?;
        Ok(mac(proof, b"AetherFlow exact camera preset v3",
               &[identity.as_bytes(), project.as_bytes(), tag, &packed]))
    } else {
        Ok(challenge_mac(proof, identity, project, tag))
    }
}

fn reply_mac(proof: Uuid, identity: Uuid, tag: &[u8; 32],
    context: &Option<serde_json::Value>) -> R<[u8; 32]> {
    let packed = serde_json::to_vec(context).map_err(|_| NOT_LIVE)?;
    Ok(mac(proof, b"AetherFlow Live UI reply v2", &[identity.as_bytes(),tag,&packed]))
}

pub struct NativeQuery {
    pub requested_project: String,
    pub expires: Instant,
    pub camera: Option<Command>,
    pub(super) navigation: Option<Navigation>,
    pub(super) playback: Option<PlaybackCommand>,
    reply: SyncSender<Option<serde_json::Value>>,
}
impl NativeQuery {
    pub fn reply(self, context: Option<serde_json::Value>) {
        if Instant::now() < self.expires {
            let _ = self.reply.try_send(context);
        }
    }
}

pub struct Endpoint {
    capability: Capability,
    cancel: Arc<AtomicBool>,
    expires: Instant,
}

impl Endpoint {
    #[cfg(test)]
    pub fn start(project: String, tag: [u8; 32], lifetime: Duration) -> R<(Self, async_channel::Receiver<NativeQuery>)> {
        Self::start_scoped(project, tag, lifetime, false, false)
    }

    pub fn start_scoped(project: String, tag: [u8; 32], lifetime: Duration, camera_enabled: bool, navigation_enabled: bool)
        -> R<(Self, async_channel::Receiver<NativeQuery>)>
    {
        Self::start_with_playback(project,tag,lifetime,camera_enabled,navigation_enabled,false)
    }

    pub fn start_with_playback(project: String, tag: [u8; 32], lifetime: Duration,
        camera_enabled: bool, navigation_enabled: bool, playback_enabled: bool)
        -> R<(Self, async_channel::Receiver<NativeQuery>)>
    {
        if project.is_empty() || project.len() > 96 || lifetime.is_zero() {
            return Err(NOT_LIVE);
        }
        let deadline = Instant::now() + lifetime.min(Duration::from_secs(30 * 60));
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).map_err(|_| NOT_LIVE)?;
        listener.set_nonblocking(true).map_err(|_| NOT_LIVE)?;
        let port = listener.local_addr().map_err(|_| NOT_LIVE)?.port();
        let capability = Capability { port, proof: Uuid::new_v4() };
        let (tx, rx) = async_channel::bounded(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        thread::Builder::new().name("aetherflow-ui-context".into()).spawn(move || {
            while !stop.load(Ordering::Acquire) && !tx.is_closed() && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut io, addr)) if addr.ip().is_loopback() => {
                        let accepted_at = Instant::now();
                        // Explicitly override any inherited nonblocking listener property.
                        if io.set_nonblocking(false).is_ok() {
                            let _ = handle(&mut io, capability, &project, &tag, &tx, &stop, accepted_at, deadline, camera_enabled, navigation_enabled, playback_enabled);
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(IDLE),
                    Err(_) => break,
                }
            }
        }).map_err(|_| NOT_LIVE)?;
        Ok((Self { capability, cancel, expires: deadline }, rx))
    }

    pub fn current_capability(&self) -> Option<Capability> {
        (!self.cancel.load(Ordering::Acquire) && Instant::now() < self.expires)
            .then_some(self.capability)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn handle(io: &mut TcpStream,
          cap: Capability, project: &str, tag: &[u8; 32], tx: &async_channel::Sender<NativeQuery>,
          stop: &AtomicBool, accepted: Instant, lease: Instant, camera_enabled: bool, navigation_enabled: bool, playback_enabled: bool) -> R<()>
{
    let raw = read_frame(io, MANAGED_MODULE_REQUEST_MAX, (accepted + REQUEST_TIME).min(lease))?;
    let request: WireRequest = serde_json::from_slice(&raw).map_err(|_| NOT_LIVE)?;
    if raw.len() > request.limit() { return Err(NOT_LIVE); }
    let expected = request_mac(cap.proof, request.identity, project, tag, request.camera.as_ref(), request.navigation.as_ref(), request.playback.as_ref())?;
    if request.identity.is_nil() || !equal_mac(&expected, &request.mac) || request.project != project
        || &request.scope_tag != tag || stop.load(Ordering::Acquire)
        || match (request.camera.is_some(), request.navigation.is_some(), request.playback.is_some()) {
            (false,false,false) => request.schema != 2,
            (true,false,false) => request.schema != 3 || !camera_enabled,
            (false,true,false) => request.schema != 4 || !navigation_enabled,
            (false,false,true) => request.schema != 5 || !playback_enabled,
            _ => true,
        } {
        return Err(NOT_LIVE);
    }
    let wait = if request.camera.is_some() || request.navigation.is_some() || request.playback.is_some() { CAMERA_TIME } else { REQUEST_TIME };
    let deadline = (accepted + wait).min(lease);
    let (rtx, rrx) = mpsc::sync_channel(1);
    let query = NativeQuery { requested_project: request.project, expires: deadline, camera: request.camera, navigation: request.navigation, playback: request.playback, reply: rtx };
    tx.try_send(query).map_err(|_| NOT_LIVE)?;
    let context = rrx.recv_timeout(time_left(deadline)?).map_err(|_| NOT_LIVE)?;
    if stop.load(Ordering::Acquire) {
        return Err(NOT_LIVE);
    }
    let mac = reply_mac(cap.proof, request.identity, tag, &context)?;
    write_value(io, &Reply { identity: request.identity, context, mac }, REPLY_MAX, deadline)
}

fn time_left(deadline: Instant) -> R<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() { return Err(NOT_LIVE); }
    Ok(remaining)
}

fn read_all(io: &mut TcpStream, mut buf: &mut [u8], deadline: Instant) -> R<()> {
    while !buf.is_empty() {
        io.set_read_timeout(Some(time_left(deadline)?)).map_err(|_| NOT_LIVE)?;
        match io.read(buf) {
            Ok(0) => return Err(NOT_LIVE),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(NOT_LIVE),
        }
    }
    Ok(())
}

fn read_frame(io: &mut TcpStream, limit: usize, deadline: Instant) -> R<Vec<u8>> {
    let mut tag = [0; 4];
    read_all(io, &mut tag, deadline)?;
    let len = u32::from_be_bytes(tag) as usize;
    if !(1..=limit).contains(&len) { return Err(NOT_LIVE); }
    let mut value = vec![0; len];
    read_all(io, &mut value, deadline)?;
    Ok(value)
}

fn read_value<T: DeserializeOwned>(io: &mut TcpStream, limit: usize, deadline: Instant) -> R<T> {
    serde_json::from_slice(&read_frame(io, limit, deadline)?).map_err(|_| NOT_LIVE)
}

fn write_value(io: &mut TcpStream, payload: &impl Serialize, limit: usize, deadline: Instant) -> R<()> {
    let value = serde_json::to_vec(payload).map_err(|_| NOT_LIVE)?;
    if !(1..=limit).contains(&value.len()) { return Err(NOT_LIVE); }
    let len = (value.len() as u32).to_be_bytes();
    for mut buf in [&len[..], value.as_slice()] {
        while !buf.is_empty() {
            io.set_write_timeout(Some(time_left(deadline)?)).map_err(|_| NOT_LIVE)?;
            match io.write(buf) {
                Ok(0) => return Err(NOT_LIVE),
                Ok(n) => buf = &buf[n..],
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(NOT_LIVE),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const TAG: [u8; 32] = [1; 32];

    #[test]
    fn managed_module_frame_has_its_own_small_bound_without_expanding_legacy_requests() {
        let id = Uuid::new_v4();
        let project = "project-example-012345";
        let action: OpenModule = serde_json::from_value(json!({
            "commandId":id,"geometry":{"projectId":project,"windowInstance":id,"proof":id,
                "jobId":"asset-studio-job-qa0000000000","revision":u64::MAX},
            "itemId":id,"artifactId":"a".repeat(64),
            "managed":{"operationId":id,"expectedCandidateId":id,
                "manifestSha256":"b".repeat(64),"workingSha256":"c".repeat(64)}
        })).unwrap();
        let mut frame=WireRequest {schema:4,identity:id,project:project.into(),
            scope_tag:[255;32],mac:[255;32],camera:None,navigation:Some(Navigation::Module(action.clone())),playback:None};
        let size=serde_json::to_vec(&frame).unwrap().len();
        assert!(size>REQUEST_MAX && size<=frame.limit());
        assert_eq!(frame.limit(),MANAGED_MODULE_REQUEST_MAX);
        frame.navigation=Some(Navigation::Module(OpenModule { managed:None,..action }));
        assert_eq!(frame.limit(),REQUEST_MAX);
        assert!(serde_json::to_vec(&frame).unwrap().len()<=frame.limit());
    }

    #[test]
    fn exact_live_project_query_is_answered_only_by_its_open_endpoint() {
        let project="project-explicit1".to_string();
        let other="project-explicit2";
        let (endpoint, rx)=Endpoint::start(project.clone(), TAG, Duration::from_secs(8)).unwrap();
        let cap=endpoint.current_capability().unwrap();
        let (port, secret)=cap.values();
        assert_eq!(Capability::from_settings(port,&secret).unwrap().port, port);
        let wrong=Capability::from_settings(port, &Uuid::new_v4().to_string()).unwrap();
        assert_eq!(wrong.request(&project,TAG),Err(NOT_LIVE));
        assert_eq!(cap.request(other,TAG),Err(NOT_LIVE));
        assert_eq!(cap.request(&project,[7; 32]),Err(NOT_LIVE));
        assert!(rx.try_recv().is_err());

        let requested=project.clone();
        let client=thread::spawn(move ||cap.request(&requested,TAG));
        let query=rx.recv_blocking().unwrap();
        assert_eq!(query.requested_project,project);
        query.reply(Some(json!({"projectId":project,"screen":"Characters","live":true})));
        let reply=client.join().unwrap().unwrap();
        assert_eq!(reply["screen"], "Characters");
        assert_eq!(reply["live"], true);

        let requested=project.clone();
        let client=thread::spawn(move ||cap.request(&requested,TAG));
        let query=rx.recv_blocking().unwrap();
        drop(endpoint);
        query.reply(Some(json!({"projectId":project,"screen":"Assets","live":true})));
        assert_eq!(client.join().unwrap(),Err(NOT_LIVE));
        assert_eq!(cap.request(&project,TAG),Err(NOT_LIVE));
    }

    #[test]
    fn renderer_not_replying_is_never_replaced_by_a_saved_last_screen() {
        let project="project-localViewer".to_string();
        let (endpoint, rx)=Endpoint::start(project.clone(),TAG,Duration::from_secs(8)).unwrap();
        let cap=endpoint.current_capability().unwrap();
        let requested=project.clone();
        let t=thread::spawn(move ||cap.request(&requested,TAG));
        let late=rx.recv_blocking().unwrap();
        assert_eq!(t.join().unwrap(),Err(NOT_LIVE));
        late.reply(Some(json!({"projectId":project,"screen":"Gallery","live":true})));
        let requested=project.clone();
        let t=thread::spawn(move ||cap.request(&requested,TAG));
        rx.recv_blocking().unwrap().reply(Some(json!({"projectId":project,"screen":"Settings","live":true})));
        assert_eq!(t.join().unwrap().unwrap()["screen"],"Settings");
    }

    #[test]
    fn unrelated_local_listener_cannot_spoof_an_authenticated_context_reply() {
        let listener=TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST,0)).unwrap();
        let port=listener.local_addr().unwrap().port();
        let cap=Capability {port,proof:Uuid::new_v4()};
        let fake=thread::spawn(move || {
            let (mut io,_)=listener.accept().unwrap();
            let at=Instant::now()+Duration::from_secs(2);
            let request:WireRequest=read_value(&mut io,REQUEST_MAX,at).unwrap();
            let context=Some(json!({"projectId":request.project,"screen":"Fabricated"}));
            write_value(&mut io,&Reply {identity:request.identity,context,mac:[0;32]},REPLY_MAX,at).unwrap();
        });
        assert_eq!(cap.request("project-closed",TAG),Err(NOT_LIVE));
        fake.join().unwrap();
        assert_ne!(scope_tag(Path::new("/a"),"same"),scope_tag(Path::new("/b"),"same"));
    }


    #[test]
    fn read_only_connection_drops_even_a_correctly_authenticated_camera_operation() {
        use super::super::camera::{Preset, Slot, Witness};
        let project="project-explicit1".to_string();
        let (endpoint, rx)=Endpoint::start(project.clone(), TAG, Duration::from_secs(8)).unwrap();
        let cap=endpoint.current_capability().unwrap();
        let action=Command { id:Uuid::new_v4(), preset:Preset::Left, target:Witness {
            project_id:project.clone(),window_instance:Uuid::new_v4(),owner_id:"character-CaMeRa".into(),
            slot:Slot::Candidate,revision_sha256:"d".repeat(64),presented_view_id:Uuid::new_v4()
        }};
        assert_eq!(cap.camera(&project,TAG,action),Err(NOT_LIVE));
        assert!(rx.try_recv().is_err());
        let requested=project.clone();
        let client=thread::spawn(move ||cap.request(&requested,TAG));
        let query=rx.recv_blocking().unwrap();
        assert!(query.camera.is_none());
        query.reply(Some(json!({"projectId":project,"cameraControl":false})));
        assert_eq!(client.join().unwrap().unwrap()["cameraControl"],false);
    }


    #[test]
    fn camera_authorization_cannot_be_reused_for_screen_navigation() {
        use super::super::navigation::{NavWitness, OpenScreen, Screen};
        let project="project-explicit1".to_string();
        let (endpoint, rx)=Endpoint::start_scoped(project.clone(), TAG, Duration::from_secs(8), true, false).unwrap();
        let cap=endpoint.current_capability().unwrap();
        let action=OpenScreen { id:Uuid::new_v4(), target:Screen::Gallery, production:None, asset:None, from:NavWitness {
            project_id:project.clone(),window_instance:Uuid::new_v4(),
            screen:Screen::Projects,screen_proof:Uuid::new_v4(),
        }};
        assert_eq!(cap.navigate(&project,TAG,action),Err(NOT_LIVE));
        assert!(rx.try_recv().is_err());
    }

}

#[cfg(test)]
#[test]
fn playback_is_a_separate_window_capability_from_read_and_navigation() {
    use super::{navigation::{NavWitness, OpenScreen, Screen}, playback};
    let tag=[15;32];
    let project="project-playbackQa".to_string();
    let target=playback::Target {
        project_id:project.clone(),window_instance:Uuid::new_v4(),asset_id:"asset-MoTiOn".into(),
        current_sha256:"b".repeat(64),candidate_sha256:"c".repeat(64),
        clip:"Walk · снег".into(),duration_ms:4000,proof:Uuid::new_v4(),
    };
    let action=PlaybackCommand {id:Uuid::new_v4(),target:target.clone(),action:playback::Action::Seek {time_ms:240}};
    let life=Duration::from_secs(8);
    let (only_read,r)=Endpoint::start(project.clone(),tag,life).unwrap();
    assert_eq!(only_read.current_capability().unwrap().playback(&project,tag,action.clone()),Err(NOT_LIVE));
    assert!(r.try_recv().is_err());
    let (navigation,n)=Endpoint::start_scoped(project.clone(),tag,life,false,true).unwrap();
    assert_eq!(navigation.current_capability().unwrap().playback(&project,tag,action.clone()),Err(NOT_LIVE));
    assert!(n.try_recv().is_err());
    let (enabled,e)=Endpoint::start_with_playback(project.clone(),tag,life,false,false,true).unwrap();
    let cap=enabled.current_capability().unwrap();
    let nav=OpenScreen {id:Uuid::new_v4(),target:Screen::Projects,production:None,asset:None,from:NavWitness {
        project_id:project.clone(),window_instance:target.window_instance,screen:Screen::Assets,screen_proof:target.proof,
    }};
    assert_eq!(cap.navigate(&project,tag,nav),Err(NOT_LIVE));
    assert!(e.try_recv().is_err());
    let project_clone=project.clone();
    let send=action.clone();
    let client=thread::spawn(move ||cap.playback(&project_clone,tag,send));
    let query=e.recv_blocking().unwrap();
    assert_eq!(query.playback.as_ref(),Some(&action));
    assert!(query.navigation.is_none() && query.camera.is_none());
    query.reply(Some(serde_json::json!({"projectId":project,"sampleMs":240})));
    assert_eq!(client.join().unwrap().unwrap()["sampleMs"],240);
}
