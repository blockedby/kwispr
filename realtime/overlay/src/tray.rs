//! StatusNotifierItem tray icon; runs on ksni's own thread next to the GPUI loop.

use ksni::{blocking::TrayMethods as _, menu::StandardItem};

use crate::{Event, Sender, say};

pub struct Tray(Sender);

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "kwispr-overlay-spike".into()
    }

    fn title(&self) -> String {
        "Kwispr overlay spike".into()
    }

    fn icon_name(&self) -> String {
        "audio-input-microphone".into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        say!("tray: activate");
        let _ = self.0.unbounded_send(Event::Toggle);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Показать/скрыть".into(),
                activate: Box::new(|this: &mut Self| {
                    say!("tray: menu toggle");
                    let _ = this.0.unbounded_send(Event::Toggle);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Выход".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self| {
                    say!("tray: menu quit");
                    let _ = this.0.unbounded_send(Event::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn(sender: Sender) -> Option<ksni::blocking::Handle<Tray>> {
    match Tray(sender).spawn() {
        Ok(handle) => {
            say!("tray registered");
            Some(handle)
        }
        Err(error) => {
            say!("tray failed: {error}");
            None
        }
    }
}
