//! Which modifiers are physically down, from KWin's `org_kde_kwin_keystate`.
//! Pasting while one is still held would turn Shift+Insert into something else.

use std::time::{Duration, Instant};

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};
use wayland_protocols_plasma::keystate::client::org_kde_kwin_keystate::{
    self as keystate, OrgKdeKwinKeystate,
};

#[derive(Default)]
struct State {
    /// Alt, Control, Shift, Meta, AltGr.
    held: [bool; 5],
}

pub struct Modifiers {
    queue: EventQueue<State>,
    proxy: OrgKdeKwinKeystate,
    state: State,
}

impl Modifiers {
    pub fn connect() -> Result<Self, String> {
        let text = |e: &dyn std::fmt::Display| format!("keystate: {e}");
        let connection = Connection::connect_to_env().map_err(|e| text(&e))?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|e| text(&e))?;
        // Version 5 is the first that reports modifiers.
        let proxy = globals
            .bind(&queue.handle(), 5..=5, ())
            .map_err(|e| text(&e))?;
        Ok(Self {
            queue,
            proxy,
            state: State::default(),
        })
    }

    fn held(&mut self) -> Result<bool, String> {
        self.proxy.fetchStates();
        self.queue
            .roundtrip(&mut self.state)
            .map_err(|e| format!("keystate: {e}"))?;
        Ok(self.state.held.contains(&true))
    }

    /// `Ok(false)` if something is still down after `limit`.
    pub fn wait_released(&mut self, limit: Duration) -> Result<bool, String> {
        let deadline = Instant::now() + limit;
        while self.held()? {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(true)
    }
}

impl Dispatch<OrgKdeKwinKeystate, ()> for State {
    fn event(
        state: &mut Self,
        _: &OrgKdeKwinKeystate,
        event: keystate::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let keystate::Event::StateChanged { key, state: value } = event {
            // Keys 3..=7 are the modifiers; latched, locked and pressed all count.
            if let Some(held) = (key as usize)
                .checked_sub(3)
                .and_then(|i| state.held.get_mut(i))
            {
                *held = value != 0;
            }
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
