//! A clipboard owner over `ext_data_control_v1`. Unlike `wl-copy` it can offer
//! several types at once (needed to put an image back) and it sees when another
//! program actually reads the data, so restoring never races the paste.

use std::{
    collections::HashMap,
    io::{Read as _, Write as _},
    os::{
        fd::{AsFd as _, AsRawFd as _},
        unix::net::UnixStream,
    },
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy as _, QueueHandle,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1},
};

/// Every offered type with its bytes.
pub type Contents = Arc<Vec<(String, Vec<u8>)>>;

/// Klipper keeps entries carrying this out of its history.
const HINT: &str = "x-kde-passwordManagerHint";
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];
/// Larger clipboards are not copied, so they cannot be restored.
const LIMIT: usize = 64 << 20;
const READ_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Clipboard,
    Primary,
}

pub fn text_contents(text: &str, hidden: bool) -> Contents {
    let mut contents: Vec<_> = TEXT_TYPES
        .iter()
        .map(|mime| (mime.to_string(), text.as_bytes().to_vec()))
        .collect();
    if hidden {
        contents.push((HINT.into(), b"secret".to_vec()));
    }
    Arc::new(contents)
}

/// Marks restored contents so that putting them back adds no history entry.
pub fn hidden(contents: &Contents) -> Contents {
    let mut copy = (**contents).clone();
    if !copy.iter().any(|(mime, _)| mime == HINT) {
        copy.push((HINT.into(), b"secret".to_vec()));
    }
    Arc::new(copy)
}

type Reply<T> = mpsc::Sender<T>;

enum Request {
    Save(Selection, Reply<Result<Option<Contents>, String>>),
    Set(Selection, Option<Contents>, Reply<()>),
    /// Is our data still the selection, and when was it last read?
    Status(Selection, Reply<(bool, Option<Instant>)>),
}

pub struct Clipboard {
    requests: mpsc::Sender<Request>,
    wake: UnixStream,
}

impl Clipboard {
    pub fn connect() -> Result<Self, String> {
        let (requests, receiver) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let (wake, woken) = UnixStream::pair().map_err(|e| e.to_string())?;
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || match Owner::connect() {
                Ok((owner, queue)) => {
                    let _ = ready.send(Ok(()));
                    if let Err(error) = owner.run(queue, receiver, woken) {
                        log::error!("clipboard connection lost: {error}");
                    }
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            })
            .map_err(|e| e.to_string())?;
        started.recv().map_err(|e| e.to_string())??;
        Ok(Self { requests, wake })
    }

    fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, String> {
        let (reply, answer) = mpsc::channel();
        self.requests
            .send(request(reply))
            .map_err(|_| "clipboard thread is gone".to_string())?;
        (&self.wake).write_all(&[0]).map_err(|e| e.to_string())?;
        answer
            .recv_timeout(READ_TIMEOUT * 3)
            .map_err(|_| "clipboard did not answer".into())
    }

    /// `None` is an empty selection; an error means it cannot be restored.
    pub fn save(&self, selection: Selection) -> Result<Option<Contents>, String> {
        self.ask(|r| Request::Save(selection, r))?
    }

    pub fn set(&self, selection: Selection, contents: Option<Contents>) -> Result<(), String> {
        self.ask(|r| Request::Set(selection, contents, r))
    }

    pub fn status(&self, selection: Selection) -> Result<(bool, Option<Instant>), String> {
        self.ask(|r| Request::Status(selection, r))
    }
}

#[derive(Default)]
struct Slot {
    /// What the compositor says is selected, ours or not.
    offer: Option<ExtDataControlOfferV1>,
    ours: Option<(ExtDataControlSourceV1, Contents)>,
    read: Option<Instant>,
}

#[derive(Default)]
struct State {
    types: HashMap<ObjectId, Vec<String>>,
    clipboard: Slot,
    primary: Slot,
}

impl State {
    fn slot(&mut self, selection: Selection) -> &mut Slot {
        match selection {
            Selection::Clipboard => &mut self.clipboard,
            Selection::Primary => &mut self.primary,
        }
    }
}

struct Owner {
    connection: Connection,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
    state: State,
}

impl Owner {
    fn connect() -> Result<(Self, EventQueue<State>), String> {
        let text = |e: &dyn std::fmt::Display| format!("wayland clipboard: {e}");
        let connection = Connection::connect_to_env().map_err(|e| text(&e))?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|e| text(&e))?;
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|e| text(&e))?;
        let manager: ExtDataControlManagerV1 =
            globals.bind(&handle, 1..=1, ()).map_err(|e| text(&e))?;
        let device = manager.get_data_device(&seat, &handle, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| text(&e))?;
        Ok((
            Self {
                connection,
                manager,
                device,
                state,
            },
            queue,
        ))
    }

    fn run(
        mut self,
        mut queue: EventQueue<State>,
        requests: mpsc::Receiver<Request>,
        woken: UnixStream,
    ) -> Result<(), Box<dyn std::error::Error>> {
        woken.set_nonblocking(true)?;
        loop {
            queue.dispatch_pending(&mut self.state)?;
            queue.flush()?;
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut fds = [
                pollfd(guard.connection_fd().as_raw_fd()),
                pollfd(woken.as_raw_fd()),
            ];
            // SAFETY: two valid descriptors in a live array.
            unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if fds[0].revents != 0 {
                guard.read()?;
            } else {
                drop(guard);
            }
            if fds[1].revents != 0 {
                let mut sink = [0; 16];
                if matches!((&woken).read(&mut sink), Ok(0)) {
                    return Ok(());
                }
            }
            while let Ok(request) = requests.try_recv() {
                // See every event the compositor has sent before answering.
                queue.roundtrip(&mut self.state)?;
                match request {
                    Request::Save(selection, reply) => {
                        let _ = reply.send(self.save(selection));
                    }
                    Request::Set(selection, contents, reply) => {
                        self.set(selection, contents, &queue.handle());
                        queue.roundtrip(&mut self.state)?;
                        let _ = reply.send(());
                    }
                    Request::Status(selection, reply) => {
                        let slot = self.state.slot(selection);
                        let _ = reply.send((slot.ours.is_some(), slot.read));
                    }
                }
            }
        }
    }

    fn save(&mut self, selection: Selection) -> Result<Option<Contents>, String> {
        let slot = self.state.slot(selection);
        if let Some((_, contents)) = &slot.ours {
            // Reading our own offer from this thread would deadlock.
            return Ok(Some(contents.clone()));
        }
        let Some(offer) = slot.offer.clone() else {
            return Ok(None);
        };
        let types = self
            .state
            .types
            .get(&offer.id())
            .cloned()
            .unwrap_or_default();
        let types = worth_keeping(types);
        let deadline = Instant::now() + READ_TIMEOUT;
        let mut budget = LIMIT;
        let mut contents = Vec::with_capacity(types.len());
        for mime in types {
            let (reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
            offer.receive(mime.clone(), writer.as_fd());
            drop(writer);
            self.connection.flush().map_err(|e| e.to_string())?;
            let data = read_all(reader, deadline, budget).map_err(|e| format!("{mime}: {e}"))?;
            budget -= data.len();
            contents.push((mime, data));
        }
        Ok((!contents.is_empty()).then(|| Arc::new(contents)))
    }

    fn set(
        &mut self,
        selection: Selection,
        contents: Option<Contents>,
        handle: &QueueHandle<State>,
    ) {
        let source = contents.map(|contents| {
            let source = self.manager.create_data_source(handle, selection);
            for (mime, _) in contents.iter() {
                source.offer(mime.clone());
            }
            (source, contents)
        });
        let proxy = source.as_ref().map(|(s, _)| s);
        match selection {
            Selection::Clipboard => self.device.set_selection(proxy),
            Selection::Primary => self.device.set_primary_selection(proxy),
        }
        let slot = self.state.slot(selection);
        slot.ours = source;
        slot.read = None;
    }
}

/// Qt offers a picture in dozens of formats converted on demand, and each EPS
/// one takes about a second. They add nothing to the PNG next to them.
fn worth_keeping(mut types: Vec<String>) -> Vec<String> {
    let offers = |mime: &str| types.iter().any(|t| t == mime);
    if offers("application/x-qt-image") && offers("image/png") {
        types.retain(|t| !matches!(t.as_str(), "image/eps" | "image/epsf" | "image/epsi"));
    }
    types
}

fn pollfd(fd: i32) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

fn read_all(
    mut reader: std::io::PipeReader,
    deadline: Instant,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut chunk = [0; 65536];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let mut fds = [pollfd(reader.as_raw_fd())];
        // SAFETY: one valid descriptor.
        if unsafe { libc::poll(fds.as_mut_ptr(), 1, left.as_millis() as i32) } <= 0 {
            return Err("the owner did not send it in time".into());
        }
        match reader.read(&mut chunk).map_err(|e| e.to_string())? {
            0 => return Ok(data),
            n if data.len() + n > limit => return Err("too large to keep".into()),
            n => data.extend_from_slice(&chunk[..n]),
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(State: ignore WlSeat);
wayland_client::delegate_noop!(State: ExtDataControlManagerV1);

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (selection, offer) = match event {
            device::Event::Selection { id } => (Selection::Clipboard, id),
            device::Event::PrimarySelection { id } => (Selection::Primary, id),
            _ => return,
        };
        if let Some(old) = std::mem::replace(&mut state.slot(selection).offer, offer) {
            state.types.remove(&old.id());
            old.destroy();
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for State {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let offer::Event::Offer { mime_type } = event {
            state.types.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Selection> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: source::Event,
        selection: &Selection,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let slot = state.slot(*selection);
        match event {
            source::Event::Send { mime_type, fd } => {
                let Some((ours, contents)) = &slot.ours else {
                    return;
                };
                if ours.id() != source.id() {
                    return;
                }
                if mime_type != HINT {
                    slot.read = Some(Instant::now());
                }
                let contents = contents.clone();
                // A slow reader must not stall the event loop.
                std::thread::spawn(move || {
                    if let Some((_, data)) = contents.iter().find(|(m, _)| *m == mime_type) {
                        let _ = std::fs::File::from(fd).write_all(data);
                    }
                });
            }
            source::Event::Cancelled => {
                if slot
                    .ours
                    .as_ref()
                    .is_some_and(|(s, _)| s.id() == source.id())
                {
                    slot.ours = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_converted_eps_is_left_out() {
        let types = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let qt = types(&[
            "application/x-qt-image",
            "image/png",
            "image/eps",
            "image/bmp",
        ]);
        assert_eq!(
            worth_keeping(qt),
            types(&["application/x-qt-image", "image/png", "image/bmp"])
        );
        let drawing = types(&["image/eps", "image/png"]);
        assert_eq!(worth_keeping(drawing.clone()), drawing);
    }
}
