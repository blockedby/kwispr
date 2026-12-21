//! StatusNotifierItem tray icon; runs on ksni's own thread next to the GPUI loop.

use ksni::{
    blocking::{Handle, TrayMethods as _},
    menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
};

use crate::{
    app::{Event, Sender},
    config::Profanity,
    state::Input,
};

pub struct Tray {
    sender: Sender,
    pub status: String,
    pub fillers: bool,
    pub profanity: Profanity,
}

const MODES: [(Profanity, &str); 3] = [
    (Profanity::Off, "Как есть"),
    (Profanity::Remove, "Убирать"),
    (Profanity::Mask, "Маскировать"),
];

impl Tray {
    fn send(&self, event: Event) {
        let _ = self.sender.unbounded_send(event);
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "kwispr-live".into()
    }

    fn title(&self) -> String {
        "Kwispr Live".into()
    }

    fn icon_name(&self) -> String {
        "audio-input-microphone".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Kwispr Live".into(),
            description: self.status.clone(),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.status.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            CheckmarkItem {
                label: "Убирать слова-паразиты".into(),
                checked: self.fillers,
                activate: Box::new(|this: &mut Self| {
                    this.fillers = !this.fillers;
                    this.send(Event::Switches(this.fillers, this.profanity));
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Мат".into(),
                submenu: vec![
                    RadioGroup {
                        selected: MODES
                            .iter()
                            .position(|m| m.0 == self.profanity)
                            .unwrap_or(0),
                        select: Box::new(|this: &mut Self, index| {
                            this.profanity = MODES[index].0;
                            this.send(Event::Switches(this.fillers, this.profanity));
                        }),
                        options: MODES
                            .iter()
                            .map(|(_, label)| RadioItem {
                                label: (*label).into(),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Отменить диктовку".into(),
                icon_name: "dialog-cancel".into(),
                activate: Box::new(|this: &mut Self| this.send(Event::Input(Input::Cancel))),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Выход".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self| this.send(Event::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn(sender: Sender, fillers: bool, profanity: Profanity) -> Option<Handle<Tray>> {
    let tray = Tray {
        sender,
        status: "Загрузка модели".into(),
        fillers,
        profanity,
    };
    tray.spawn()
        .inspect_err(|e| log::error!("no tray icon: {e}"))
        .ok()
}
