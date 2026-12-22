use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider, DrawingArea,
    Image, Label, Orientation, ProgressBar, Revealer, RevealerTransitionType,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::dbus::{IncomingNotification, NotificationBackend, SignalEmitter};

const DEFAULT_TIMEOUT_MS: u64 = 5500;
const MAX_VISIBLE: usize = 5;

struct CardEntry {
    revealer: Revealer,
    emitter: SignalEmitter,
    timer: Option<glib::SourceId>,
}

pub struct NotificationCenter {
    window: ApplicationWindow,
    stack: GtkBox,
    css_provider: CssProvider,
    current_theme: RefCell<String>,
    next_id: Cell<u32>,
    cards: RefCell<HashMap<u32, CardEntry>>,
}

impl NotificationCenter {
    pub fn new(app: &Application) -> Rc<Self> {
        let css_provider = CssProvider::new();
        let theme = read_theme();
        apply_theme(&css_provider, &theme);

        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let window = ApplicationWindow::builder()
            .application(app)
            .title("slick-notify")
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class("slick-notify-window");

        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Right, true);
        window.set_margin(Edge::Top, 16);
        window.set_margin(Edge::Right, 16);
        window.set_namespace("slick-notify");

        let stack = GtkBox::new(Orientation::Vertical, 10);
        stack.add_css_class("notify-stack");
        window.set_child(Some(&stack));
        window.set_visible(false);

        Rc::new(Self {
            window,
            stack,
            css_provider,
            current_theme: RefCell::new(theme),
            next_id: Cell::new(1),
            cards: RefCell::new(HashMap::new()),
        })
    }

    fn sync_theme(&self) {
        let theme = read_theme();
        let mut cur = self.current_theme.borrow_mut();
        if *cur != theme {
            apply_theme(&self.css_provider, &theme);
            *cur = theme;
        }
    }

    fn dismiss_card(self: &Rc<Self>, id: u32, reason: u32) {
        let entry = self.cards.borrow_mut().remove(&id);
        let Some(mut entry) = entry else {
            return;
        };
        if let Some(src) = entry.timer.take() {
            src.remove();
        }
        entry.emitter.emit_closed(id, reason);
        entry.revealer.set_reveal_child(false);

        let stack = self.stack.clone();
        let window = self.window.clone();
        let revealer = entry.revealer.clone();
        let center = Rc::clone(self);
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            stack.remove(&revealer);
            if center.cards.borrow().is_empty() {
                window.set_visible(false);
            }
        });
    }
}

impl NotificationBackend for Rc<NotificationCenter> {
    fn notify(&self, notif: IncomingNotification, emitter: SignalEmitter) -> u32 {
        self.sync_theme();

        let id = if notif.replaces_id != 0 {
            if let Some(mut old) = self.cards.borrow_mut().remove(&notif.replaces_id) {
                if let Some(src) = old.timer.take() {
                    src.remove();
                }
                self.stack.remove(&old.revealer);
            }
            notif.replaces_id
        } else {
            let id = self.next_id.get();
            self.next_id.set(id.wrapping_add(1).max(1));
            id
        };

        // Keep stack bounded so old notifications don't fill the screen.
        let excess_id = {
            let cards = self.cards.borrow();
            if cards.len() >= MAX_VISIBLE {
                cards.keys().min().copied()
            } else {
                None
            }
        };
        if let Some(old_id) = excess_id {
            self.dismiss_card(old_id, 1);
        }

        let card = GtkBox::new(Orientation::Horizontal, 10);
        card.add_css_class("notify-card");
        match notif.urgency {
            0 => card.add_css_class("urgency-low"),
            2 => card.add_css_class("urgency-critical"),
            _ => {}
        }

        let icon = build_icon(&notif.app_icon, &self.current_theme.borrow());
        icon.set_valign(Align::Start);
        card.append(&icon);

        let content = GtkBox::new(Orientation::Vertical, 4);
        content.set_hexpand(true);

        let header = GtkBox::new(Orientation::Horizontal, 8);
        let app_label = Label::new(Some(if notif.app_name.is_empty() {
            "Notification"
        } else {
            &notif.app_name
        }));
        app_label.add_css_class("notify-app");
        app_label.set_halign(Align::Start);
        app_label.set_hexpand(true);
        app_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        header.append(&app_label);

        let close_btn = Button::with_label("×");
        close_btn.add_css_class("notify-close");
        let center_close = Rc::clone(self);
        close_btn.connect_clicked(move |_| {
            center_close.dismiss_card(id, 2);
        });
        header.append(&close_btn);
        content.append(&header);

        if !notif.summary.is_empty() {
            let summary = Label::new(Some(&notif.summary));
            summary.add_css_class("notify-summary");
            summary.set_halign(Align::Start);
            summary.set_wrap(true);
            summary.set_xalign(0.0);
            content.append(&summary);
        }

        if !notif.body.is_empty() {
            let body = Label::new(None);
            body.add_css_class("notify-body");
            body.set_halign(Align::Start);
            body.set_wrap(true);
            body.set_xalign(0.0);
            if gtk4::pango::parse_markup(&notif.body, '\0').is_ok() {
                body.set_markup(&notif.body);
            } else {
                body.set_text(&notif.body);
            }
            content.append(&body);
        }

        if let Some(pct) = notif.progress {
            let bar = ProgressBar::new();
            bar.add_css_class("notify-progress");
            bar.set_fraction((pct as f64 / 100.0).clamp(0.0, 1.0));
            bar.set_margin_top(4);
            content.append(&bar);
        }

        if !notif.actions.is_empty() {
            let actions_box = GtkBox::new(Orientation::Horizontal, 6);
            actions_box.set_margin_top(4);
            for (key, label) in notif.actions {
                if label.is_empty() {
                    continue;
                }
                let btn = Button::with_label(&label);
                btn.add_css_class("notify-action");
                let emitter_btn = emitter.clone();
                let center_btn = Rc::clone(self);
                btn.connect_clicked(move |_| {
                    emitter_btn.emit_action(id, &key);
                    center_btn.dismiss_card(id, 2);
                });
                actions_box.append(&btn);
            }
            content.append(&actions_box);
        }

        card.append(&content);

        let click = gtk4::GestureClick::new();
        let center_click = Rc::clone(self);
        click.connect_released(move |_, _, _, _| {
            center_click.dismiss_card(id, 2);
        });
        card.add_controller(click);

        let revealer = Revealer::builder()
            .transition_type(RevealerTransitionType::SlideDown)
            .transition_duration(180)
            .reveal_child(false)
            .child(&card)
            .build();

        self.stack.prepend(&revealer);
        self.window.set_visible(true);
        revealer.set_reveal_child(true);

        let timeout_ms = match notif.expire_timeout {
            0 => None,
            t if t < 0 => {
                if notif.urgency == 2 {
                    None
                } else {
                    Some(DEFAULT_TIMEOUT_MS)
                }
            }
            t => Some((t as u64).clamp(1000, 30000)),
        };

        let timer = timeout_ms.map(|ms| {
            let center_t = Rc::clone(self);
            glib::timeout_add_local_once(Duration::from_millis(ms), move || {
                center_t.dismiss_card(id, 1);
            })
        });

        self.cards.borrow_mut().insert(
            id,
            CardEntry {
                revealer,
                emitter,
                timer,
            },
        );

        id
    }

    fn close(&self, id: u32, reason: u32) {
        self.dismiss_card(id, reason);
    }
}

fn build_icon(app_icon: &str, theme: &str) -> GtkBox {
    let badge = GtkBox::new(Orientation::Horizontal, 0);
    badge.add_css_class("notify-icon-badge");
    badge.set_halign(Align::Center);
    badge.set_valign(Align::Center);

    let trimmed = app_icon.strip_prefix("file://").unwrap_or(app_icon);
    let has_theme_icon = !app_icon.is_empty()
        && gtk4::gdk::Display::default()
            .map(|d| gtk4::IconTheme::for_display(&d).has_icon(app_icon))
            .unwrap_or(false);

    if !trimmed.is_empty() && Path::new(trimmed).exists() {
        let img = Image::from_file(trimmed);
        img.set_pixel_size(22);
        img.set_hexpand(true);
        img.set_vexpand(true);
        img.set_halign(Align::Center);
        img.set_valign(Align::Center);
        badge.append(&img);
    } else if has_theme_icon {
        let img = Image::from_icon_name(app_icon);
        img.set_pixel_size(20);
        img.set_hexpand(true);
        img.set_vexpand(true);
        img.set_halign(Align::Center);
        img.set_valign(Align::Center);
        badge.append(&img);
    } else {
        let is_dark = theme == "dark";
        let bell = DrawingArea::new();
        bell.set_content_width(20);
        bell.set_content_height(20);
        bell.set_hexpand(true);
        bell.set_vexpand(true);
        bell.set_halign(Align::Center);
        bell.set_valign(Align::Center);
        bell.set_draw_func(move |_, cr, w, h| {
            let s = (w.min(h) as f64) / 24.0;
            cr.scale(s, s);
            if is_dark {
                cr.set_source_rgba(0.95, 0.98, 1.0, 0.95);
            } else {
                cr.set_source_rgba(0.06, 0.09, 0.16, 0.90);
            }
            cr.set_line_width(1.9);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            cr.set_line_join(gtk4::cairo::LineJoin::Round);
            // Bell dome & skirt (arc_negative goes upward in Y-down screen coords)
            cr.move_to(18.0, 16.0);
            cr.line_to(18.0, 10.0);
            cr.arc_negative(12.0, 10.0, 6.0, 0.0, -std::f64::consts::PI);
            cr.line_to(6.0, 16.0);
            cr.line_to(4.0, 18.0);
            cr.line_to(20.0, 18.0);
            cr.close_path();
            let _ = cr.stroke();
            // Clapper
            cr.arc(12.0, 19.5, 1.7, 0.0, std::f64::consts::PI);
            let _ = cr.stroke();
        });
        badge.append(&bell);
    }

    badge
}

fn read_theme() -> String {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_default()
                .join(".config")
        });
    match std::fs::read_to_string(base.join("slickos/theme"))
        .unwrap_or_default()
        .trim()
    {
        "light" => "light".to_string(),
        _ => "dark".to_string(),
    }
}

fn apply_theme(provider: &CssProvider, theme: &str) {
    if let Some(settings) = gtk4::Settings::default() {
        settings.set_gtk_application_prefer_dark_theme(theme == "dark");
    }
    provider.load_from_string(if theme == "dark" {
        include_str!("style.css")
    } else {
        include_str!("style_light.css")
    });
}
