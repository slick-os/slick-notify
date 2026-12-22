use std::collections::HashMap;
use std::rc::Rc;

use gtk4::gio;
use gtk4::glib::{self, VariantTy};

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

const INTROSPECTION_XML: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="Notify">
      <arg type="s" name="app_name" direction="in"/>
      <arg type="u" name="replaces_id" direction="in"/>
      <arg type="s" name="app_icon" direction="in"/>
      <arg type="s" name="summary" direction="in"/>
      <arg type="s" name="body" direction="in"/>
      <arg type="as" name="actions" direction="in"/>
      <arg type="a{sv}" name="hints" direction="in"/>
      <arg type="i" name="expire_timeout" direction="in"/>
      <arg type="u" name="id" direction="out"/>
    </method>
    <method name="CloseNotification">
      <arg type="u" name="id" direction="in"/>
    </method>
    <method name="GetCapabilities">
      <arg type="as" name="capabilities" direction="out"/>
    </method>
    <method name="GetServerInformation">
      <arg type="s" name="name" direction="out"/>
      <arg type="s" name="vendor" direction="out"/>
      <arg type="s" name="version" direction="out"/>
      <arg type="s" name="spec_version" direction="out"/>
    </method>
    <signal name="NotificationClosed">
      <arg type="u" name="id"/>
      <arg type="u" name="reason"/>
    </signal>
    <signal name="ActionInvoked">
      <arg type="u" name="id"/>
      <arg type="s" name="action_key"/>
    </signal>
  </interface>
</node>
"#;

#[derive(Clone, Debug)]
pub struct IncomingNotification {
    pub replaces_id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<(String, String)>,
    pub urgency: u8,
    pub progress: Option<i32>,
    pub expire_timeout: i32,
}

pub trait NotificationBackend {
    fn notify(&self, notif: IncomingNotification, emitter: SignalEmitter) -> u32;
    fn close(&self, id: u32, reason: u32);
}

#[derive(Clone)]
pub struct SignalEmitter {
    conn: gio::DBusConnection,
}

impl SignalEmitter {
    pub fn emit_closed(&self, id: u32, reason: u32) {
        let _ = self.conn.emit_signal(
            None,
            OBJECT_PATH,
            BUS_NAME,
            "NotificationClosed",
            Some(&(id, reason).into()),
        );
    }

    pub fn emit_action(&self, id: u32, action_key: &str) {
        let _ = self.conn.emit_signal(
            None,
            OBJECT_PATH,
            BUS_NAME,
            "ActionInvoked",
            Some(&(id, action_key).into()),
        );
    }
}

pub fn start_dbus_server<B: NotificationBackend + 'static>(backend: Rc<B>) -> gio::OwnerId {
    let node = gio::DBusNodeInfo::for_xml(INTROSPECTION_XML).expect("valid introspection XML");
    let iface = node
        .lookup_interface(BUS_NAME)
        .expect("Notifications interface present");

    gio::bus_own_name(
        gio::BusType::Session,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        move |conn, _| {
            let backend = Rc::clone(&backend);
            let iface = iface.clone();
            let reg_conn = conn.clone();
            let _ = reg_conn
                .register_object(OBJECT_PATH, &iface)
                .method_call(move |conn, _sender, _path, _iface, method, params, invocation| {
                    match method {
                        "Notify" => {
                            let parsed: Option<(
                                String,
                                u32,
                                String,
                                String,
                                String,
                                Vec<String>,
                                HashMap<String, glib::Variant>,
                                i32,
                            )> = params.get();
                            let Some((
                                app_name,
                                replaces_id,
                                app_icon,
                                summary,
                                body,
                                raw_actions,
                                hints,
                                expire_timeout,
                            )) = parsed
                            else {
                                invocation.return_error(
                                    gio::DBusError::InvalidArgs,
                                    "invalid Notify arguments",
                                );
                                return;
                            };

                            let urgency = hints
                                .get("urgency")
                                .and_then(|v| {
                                    if v.is_type(VariantTy::BYTE) {
                                        v.get::<u8>()
                                    } else if v.is_type(VariantTy::UINT32) {
                                        v.get::<u32>().map(|n| n as u8)
                                    } else if v.is_type(VariantTy::INT32) {
                                        v.get::<i32>().map(|n| n as u8)
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(1);

                            let progress = hints
                                .get("value")
                                .and_then(|v| {
                                    if v.is_type(VariantTy::INT32) {
                                        v.get::<i32>()
                                    } else if v.is_type(VariantTy::UINT32) {
                                        v.get::<u32>().map(|n| n as i32)
                                    } else {
                                        None
                                    }
                                })
                                .map(|n| n.clamp(0, 100));

                            let actions = raw_actions
                                .chunks_exact(2)
                                .map(|pair| (pair[0].clone(), pair[1].clone()))
                                .collect();

                            let id = backend.notify(
                                IncomingNotification {
                                    replaces_id,
                                    app_name,
                                    app_icon,
                                    summary,
                                    body,
                                    actions,
                                    urgency,
                                    progress,
                                    expire_timeout,
                                },
                                SignalEmitter { conn: conn.clone() },
                            );
                            invocation.return_value(Some(&(id,).into()));
                        }
                        "CloseNotification" => {
                            if let Some((id,)) = params.get::<(u32,)>() {
                                backend.close(id, 3);
                                invocation.return_value(None);
                            } else {
                                invocation.return_error(
                                    gio::DBusError::InvalidArgs,
                                    "invalid CloseNotification arguments",
                                );
                            }
                        }
                        "GetCapabilities" => {
                            let caps = vec![
                                "actions",
                                "body",
                                "body-markup",
                                "icon-static",
                                "persistence",
                            ];
                            invocation.return_value(Some(&(caps,).into()));
                        }
                        "GetServerInformation" => {
                            invocation.return_value(Some(
                                &("slick-notify", "SlickOS", env!("CARGO_PKG_VERSION"), "1.2")
                                    .into(),
                            ));
                        }
                        _ => {
                            invocation.return_error(
                                gio::DBusError::UnknownMethod,
                                &format!("unknown method: {method}"),
                            );
                        }
                    }
                })
                .build();
        },
        |_, _| {},
        |_, name| {
            eprintln!("slick-notify: failed to acquire D-Bus name '{name}' (another notification daemon running?)");
        },
    )
}
