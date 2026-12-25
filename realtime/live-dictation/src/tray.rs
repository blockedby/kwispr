//! StatusNotifierItem tray icon; runs on ksni's own thread next to the GPUI loop.

use std::path::{Path, PathBuf};

use ksni::{
    blocking::{Handle, TrayMethods as _},
    menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
};

use crate::{
    app::{Event, ModelAction, Sender},
    config::Profanity,
    instance,
    options::Change,
    state::{Activity, Input},
};

const ICONS: [(&str, &str); 4] = [
    (
        "kwispr-live-tray",
        include_str!("../assets/kwispr-live-tray.svg"),
    ),
    (
        "kwispr-live-tray-recording",
        include_str!("../assets/kwispr-live-tray-recording.svg"),
    ),
    (
        "kwispr-live-tray-busy",
        include_str!("../assets/kwispr-live-tray-busy.svg"),
    ),
    (
        "kwispr-live-tray-error",
        include_str!("../assets/kwispr-live-tray-error.svg"),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Ready,
    Recording,
    Busy,
    Error,
}

/// What the tray shows; the app pushes a new one whenever it differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub icon: Icon,
    pub status: String,
    pub activity: Activity,
    pub fillers: bool,
    pub profanity: Profanity,
    /// Installed models: id and name.
    pub models: Vec<(String, String)>,
    /// The one in use or on its way.
    pub model: Option<String>,
    /// What there is to say about a newer version.
    pub update: Option<String>,
    /// A recording without text can be sent again.
    pub retry: bool,
    /// There is a text to copy.
    pub last: bool,
}

pub struct Tray {
    sender: Sender,
    icons: String,
    view: View,
}

const MODES: [(Profanity, &str); 3] = [
    (Profanity::Off, "Оставлять"),
    (Profanity::Remove, "Убирать"),
    (Profanity::Mask, "Закрывать звёздочками"),
];

impl Tray {
    fn send(&self, event: Event) {
        let _ = self.sender.unbounded_send(event);
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        instance::name()
    }

    fn title(&self) -> String {
        instance::title()
    }

    fn icon_theme_path(&self) -> String {
        self.icons.clone()
    }

    fn icon_name(&self) -> String {
        let index = match self.view.icon {
            Icon::Ready => 0,
            Icon::Recording => 1,
            Icon::Busy => 2,
            Icon::Error => 3,
        };
        ICONS[index].0.into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: instance::title(),
            description: self.view.status.clone(),
            ..Default::default()
        }
    }

    /// A left click.
    fn activate(&mut self, _: i32, _: i32) {
        self.send(Event::ShowSettings);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let recording = self.view.activity == Activity::Recording;
        vec![
            StandardItem {
                label: self.view.status.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: if recording {
                    "Закончить диктовку"
                } else {
                    "Начать диктовку"
                }
                .into(),
                enabled: self.view.activity != Activity::Finishing,
                activate: Box::new(|this: &mut Self| this.send(Event::Input(Input::Toggle))),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Отменить".into(),
                icon_name: "dialog-cancel".into(),
                visible: self.view.activity != Activity::Idle,
                activate: Box::new(|this: &mut Self| this.send(Event::Input(Input::Cancel))),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Скопировать последнюю расшифровку".into(),
                icon_name: "edit-copy".into(),
                enabled: self.view.last,
                activate: Box::new(|this: &mut Self| this.send(Event::CopyLast)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Повторить последнюю запись".into(),
                icon_name: "view-refresh".into(),
                visible: self.view.retry && self.view.activity == Activity::Idle,
                activate: Box::new(|this: &mut Self| this.send(Event::Retry)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            SubMenu {
                label: "Модель".into(),
                visible: !self.view.models.is_empty(),
                submenu: vec![
                    RadioGroup {
                        // Out of range marks none.
                        selected: self
                            .view
                            .models
                            .iter()
                            .position(|m| Some(&m.0) == self.view.model.as_ref())
                            .unwrap_or(self.view.models.len()),
                        select: Box::new(|this: &mut Self, index| {
                            if let Some((id, _)) = this.view.models.get(index) {
                                this.send(Event::Model(ModelAction::Choose(id.clone())));
                            }
                        }),
                        options: self
                            .view
                            .models
                            .iter()
                            .map(|(_, name)| RadioItem {
                                // An underscore would mark a mnemonic.
                                label: name.replace('_', "__"),
                                ..Default::default()
                            })
                            .collect(),
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Убирать слова-паразиты".into(),
                checked: self.view.fillers,
                activate: Box::new(|this: &mut Self| {
                    this.view.fillers = !this.view.fillers;
                    this.send(Event::Change(Change::Fillers(this.view.fillers)));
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
                            .position(|m| m.0 == self.view.profanity)
                            .unwrap_or(0),
                        select: Box::new(|this: &mut Self, index| {
                            this.view.profanity = MODES[index].0;
                            this.send(Event::Change(Change::Profanity(this.view.profanity)));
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
                label: self.view.update.clone().unwrap_or_default(),
                icon_name: "system-software-update".into(),
                visible: self.view.update.is_some(),
                activate: Box::new(|this: &mut Self| this.send(Event::ShowUpdate)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Расшифровать файл…".into(),
                icon_name: "document-open".into(),
                activate: Box::new(|this: &mut Self| this.send(Event::ShowFiles)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Настройки…".into(),
                icon_name: "configure".into(),
                activate: Box::new(|this: &mut Self| this.send(Event::ShowSettings)),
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

/// The icons travel inside the binary, so that the tray is right even before
/// anything is installed. Returns the theme directory.
fn unpack_icons() -> std::io::Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR is not set"))?;
    let root = Path::new(&runtime).join(format!("{}-icons", instance::name()));
    let dir = root.join("hicolor/scalable/status");
    std::fs::create_dir_all(&dir)?;
    for (name, svg) in ICONS {
        std::fs::write(dir.join(format!("{name}.svg")), svg)?;
    }
    Ok(root)
}

pub fn spawn(sender: Sender, view: View) -> Option<Handle<Tray>> {
    let icons = unpack_icons()
        .inspect_err(|e| log::warn!("tray icons: {e}"))
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tray = Tray {
        sender,
        icons,
        view,
    };
    tray.spawn()
        .inspect_err(|e| log::error!("no tray icon: {e}"))
        .ok()
}

pub fn update(handle: &Handle<Tray>, view: View) {
    handle.update(|tray| tray.view = view);
}
