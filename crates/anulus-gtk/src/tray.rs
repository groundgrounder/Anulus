use crate::i18n::{Key, text};
use gtk4::{cairo, gio, glib, prelude::*};
use libadwaita as adw;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    f64::consts::PI,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

pub const APP_ID: &str = "io.github.groundgrounder.Anulus";
pub const SNI_OBJECT_PATH: &str = "/StatusNotifierItem";
pub const SNI_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const MENU_OBJECT_PATH: &str = "/StatusNotifierMenu";
pub const MENU_INTERFACE: &str = "com.canonical.dbusmenu";
pub const WATCHER_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
pub const WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";

pub const MENU_ID_ROOT: i32 = 0;
pub const MENU_ID_STATUS: i32 = 1;
pub const MENU_ID_SEP_TOP: i32 = 2;
pub const MENU_ID_SHOW_WINDOW: i32 = 3;
pub const MENU_ID_OPEN_STATS: i32 = 4;
pub const MENU_ID_SEP_BOTTOM: i32 = 5;
pub const MENU_ID_QUIT: i32 = 6;

const ICON_SIZE: i32 = 24;

static BUS_NAME_SEQ: AtomicU64 = AtomicU64::new(1);

const SNI_INTROSPECTION_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <method name="Activate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="SecondaryActivate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="ContextMenu">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Scroll">
      <arg name="delta" type="i" direction="in"/>
      <arg name="orientation" type="s" direction="in"/>
    </method>
    <signal name="NewTitle"/>
    <signal name="NewToolTip"/>
    <signal name="NewStatus">
      <arg name="status" type="s"/>
    </signal>
  </interface>
</node>
"#;

const DBUSMENU_INTROSPECTION_XML: &str = r#"
<node>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="EventGroup">
      <arg name="events" type="a(isvu)" direction="in"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="updatesNeeded" type="ai" direction="out"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <signal name="ItemsPropertiesUpdated">
      <arg name="updatedProps" type="a(ia{sv})"/>
      <arg name="removedProps" type="a(ias)"/>
    </signal>
    <signal name="LayoutUpdated">
      <arg name="revision" type="u"/>
      <arg name="parent" type="i"/>
    </signal>
    <signal name="ItemActivationRequested">
      <arg name="id" type="i"/>
      <arg name="timestamp" type="u"/>
    </signal>
  </interface>
</node>
"#;

pub trait SleepInhibitor {
    fn acquire(&mut self, reason: &str);
    fn release(&mut self);
}

pub struct GtkSleepInhibitor {
    app: glib::WeakRef<adw::Application>,
    window: glib::WeakRef<adw::ApplicationWindow>,
    cookie: Option<u32>,
}

impl GtkSleepInhibitor {
    pub fn new(app: &adw::Application, window: &adw::ApplicationWindow) -> Self {
        Self {
            app: app.downgrade(),
            window: window.downgrade(),
            cookie: None,
        }
    }
}

impl SleepInhibitor for GtkSleepInhibitor {
    fn acquire(&mut self, reason: &str) {
        if self.cookie.is_some() {
            return;
        }
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let win = self.window.upgrade();
        let cookie = app.inhibit(
            win.as_ref(),
            gtk4::ApplicationInhibitFlags::SUSPEND,
            Some(reason),
        );
        if cookie != 0 {
            self.cookie = Some(cookie);
        }
    }

    fn release(&mut self) {
        let Some(cookie) = self.cookie.take() else {
            return;
        };
        if let Some(app) = self.app.upgrade() {
            app.uninhibit(cookie);
        }
    }
}

impl Drop for GtkSleepInhibitor {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone)]
pub struct TrayCallbacks {
    pub on_show_window: Rc<dyn Fn()>,
    pub on_open_stats: Rc<dyn Fn()>,
    pub on_request_quit: Rc<dyn Fn()>,
    pub on_host_availability_changed: Rc<dyn Fn(bool)>,
}

pub fn format_status_summary(running_count: usize) -> String {
    if running_count == 0 {
        text(Key::TrayStatusIdle).to_owned()
    } else {
        format!("{running_count} {}", text(Key::TrayStatusRunningSuffix))
    }
}

/// Renders Anulus's concentric broken-ring icon at 24x24 and converts it to
/// StatusNotifierItem network-byte-order (big-endian) ARGB32 pixels.
pub fn render_tray_icon_pixmap() -> (i32, i32, Vec<u8>) {
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, ICON_SIZE, ICON_SIZE).expect("surface");
    {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        cr.set_operator(cairo::Operator::Clear);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);
        cr.set_antialias(cairo::Antialias::Best);

        let brand = &crate::palette::TRAY_BRAND_PALETTE;
        let set_rgba = |cr: &cairo::Context, (r, g, b, a): (f64, f64, f64, f64)| {
            cr.set_source_rgba(r, g, b, a);
        };

        // Rounded dark slate badge so the icon remains legible on light and dark panels.
        rounded_rect(&cr, 1.5, 1.5, 21.0, 21.0, 5.0);
        set_rgba(&cr, brand.badge_fill);
        let _ = cr.fill_preserve();
        set_rgba(&cr, brand.badge_stroke);
        cr.set_line_width(0.8);
        let _ = cr.stroke();

        let cx = 12.0;
        let cy = 12.0;

        // Outer broken ring (opening in upper-right quadrant).
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_width(1.75);
        set_rgba(&cr, brand.outer_ring);
        cr.new_sub_path();
        cr.arc(cx, cy, 7.2, -0.20 * PI, 1.58 * PI);
        let _ = cr.stroke();

        // Amber beacon dot in the outer arc opening.
        set_rgba(&cr, brand.beacon);
        cr.new_sub_path();
        cr.arc(cx + 5.2, cy - 4.7, 1.35, 0.0, 2.0 * PI);
        let _ = cr.fill();

        // Middle broken ring.
        cr.set_line_width(1.55);
        set_rgba(&cr, brand.middle_ring);
        cr.new_sub_path();
        cr.arc(cx, cy, 4.5, 0.72 * PI, 2.38 * PI);
        let _ = cr.stroke();

        // Inner core circle.
        set_rgba(&cr, brand.inner_core);
        cr.new_sub_path();
        cr.arc(cx, cy, 2.05, 0.0, 2.0 * PI);
        let _ = cr.fill();
    }

    let stride = surface.stride() as usize;
    let width = ICON_SIZE as usize;
    let height = ICON_SIZE as usize;
    let data = surface.data().expect("cairo image surface data");
    let mut argb = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let row = &data[y * stride..y * stride + width * 4];
        for x in 0..width {
            let px =
                u32::from_ne_bytes([row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]);
            let a = ((px >> 24) & 0xff) as u8;
            let (r, g, b) = if a == 0 {
                (0, 0, 0)
            } else if a == 255 {
                (
                    ((px >> 16) & 0xff) as u8,
                    ((px >> 8) & 0xff) as u8,
                    (px & 0xff) as u8,
                )
            } else {
                let unpremul =
                    |c: u32| -> u8 { ((c * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8 };
                (
                    unpremul((px >> 16) & 0xff),
                    unpremul((px >> 8) & 0xff),
                    unpremul(px & 0xff),
                )
            };
            argb.extend_from_slice(&[a, r, g, b]);
        }
    }
    (ICON_SIZE, ICON_SIZE, argb)
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -0.5 * PI, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * PI);
    cr.arc(x + r, y + h - r, r, 0.5 * PI, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

struct BusHandles {
    connection: gio::DBusConnection,
    sni_reg: Option<gio::RegistrationId>,
    menu_reg: Option<gio::RegistrationId>,
    owner_id: Option<gio::OwnerId>,
    watcher_id: Option<gio::WatcherId>,
    host_reg_sub: Option<gio::SignalSubscription>,
    host_unreg_sub: Option<gio::SignalSubscription>,
}

pub struct TrayController {
    bus_name: String,
    callbacks: TrayCallbacks,
    icon_pixmap: (i32, i32, Vec<u8>),
    running_count: Cell<usize>,
    status_summary: RefCell<String>,
    menu_revision: Cell<u32>,
    name_owned: Cell<bool>,
    watcher_present: Cell<bool>,
    registered_with_watcher: Cell<bool>,
    watcher_gen: Cell<u64>,
    host_available: Cell<bool>,
    torn_down: Cell<bool>,
    handles: RefCell<Option<BusHandles>>,
}

impl TrayController {
    pub fn start_on_session_bus(callbacks: TrayCallbacks) -> Rc<Self> {
        let controller = Self::new_unattached(callbacks);
        gio::bus_get(
            gio::BusType::Session,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak]
                controller,
                move |result| {
                    if controller.torn_down.get() {
                        return;
                    }
                    if let Ok(connection) = result {
                        controller.attach_connection(connection);
                    }
                }
            ),
        );
        controller
    }

    #[cfg(test)]
    pub fn start_on_connection(
        connection: gio::DBusConnection,
        callbacks: TrayCallbacks,
    ) -> Rc<Self> {
        let controller = Self::new_unattached(callbacks);
        controller.attach_connection(connection);
        controller
    }

    fn new_unattached(callbacks: TrayCallbacks) -> Rc<Self> {
        let seq = BUS_NAME_SEQ.fetch_add(1, Ordering::Relaxed);
        let bus_name = format!("org.kde.StatusNotifierItem-{}-{seq}", std::process::id());
        Rc::new(Self {
            bus_name,
            callbacks,
            icon_pixmap: render_tray_icon_pixmap(),
            running_count: Cell::new(0),
            status_summary: RefCell::new(format_status_summary(0)),
            menu_revision: Cell::new(1),
            name_owned: Cell::new(false),
            watcher_present: Cell::new(false),
            registered_with_watcher: Cell::new(false),
            watcher_gen: Cell::new(0),
            host_available: Cell::new(false),
            torn_down: Cell::new(false),
            handles: RefCell::new(None),
        })
    }

    #[cfg(test)]
    pub fn bus_name(&self) -> &str {
        &self.bus_name
    }

    #[cfg(test)]
    pub fn host_available(&self) -> bool {
        self.host_available.get()
    }

    #[cfg(test)]
    pub fn menu_revision(&self) -> u32 {
        self.menu_revision.get()
    }

    #[cfg(test)]
    pub fn status_summary(&self) -> String {
        self.status_summary.borrow().clone()
    }

    fn attach_connection(self: &Rc<Self>, connection: gio::DBusConnection) {
        if self.torn_down.get() || self.handles.borrow().is_some() {
            return;
        }
        let sni_node = match gio::DBusNodeInfo::for_xml(SNI_INTROSPECTION_XML) {
            Ok(info) => info,
            Err(_) => return,
        };
        let menu_node = match gio::DBusNodeInfo::for_xml(DBUSMENU_INTROSPECTION_XML) {
            Ok(info) => info,
            Err(_) => return,
        };
        let Some(sni_iface) = sni_node.lookup_interface(SNI_INTERFACE) else {
            return;
        };
        let Some(menu_iface) = menu_node.lookup_interface(MENU_INTERFACE) else {
            return;
        };

        let sni_reg = match connection
            .register_object(SNI_OBJECT_PATH, &sni_iface)
            .method_call(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _sender, _path, _iface, method, _params, invocation| {
                    this.handle_sni_method(method, invocation);
                }
            ))
            .property(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or_else]
                || "".to_variant(),
                move |_conn, _sender, _path, _iface, prop| this.get_sni_property(prop)
            ))
            .build()
        {
            Ok(id) => id,
            Err(_) => return,
        };

        let menu_reg = match connection
            .register_object(MENU_OBJECT_PATH, &menu_iface)
            .method_call(glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _sender, _path, _iface, method, params, invocation| {
                    this.handle_menu_method(method, &params, invocation);
                }
            ))
            .property(glib::clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or_else]
                || "".to_variant(),
                move |_conn, _sender, _path, _iface, prop| this.get_menu_property(prop)
            ))
            .build()
        {
            Ok(id) => id,
            Err(_) => {
                let _ = connection.unregister_object(sni_reg);
                return;
            }
        };

        let host_reg_sub = connection.subscribe_to_signal(
            None,
            Some(WATCHER_INTERFACE),
            Some("StatusNotifierHostRegistered"),
            Some(WATCHER_OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_signal| {
                    this.on_host_registered_signal();
                }
            ),
        );

        let host_unreg_sub = connection.subscribe_to_signal(
            None,
            Some(WATCHER_INTERFACE),
            Some("StatusNotifierHostUnregistered"),
            Some(WATCHER_OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_signal| {
                    this.on_host_unregistered_signal();
                }
            ),
        );

        let owner_id = gio::bus_own_name_on_connection(
            &connection,
            &self.bus_name,
            gio::BusNameOwnerFlags::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _name| {
                    if this.torn_down.get() {
                        return;
                    }
                    this.name_owned.set(true);
                    if this.watcher_present.get() {
                        this.register_with_watcher();
                    }
                }
            ),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _name| {
                    this.name_owned.set(false);
                    this.registered_with_watcher.set(false);
                    this.set_host_available(false);
                }
            ),
        );

        let watcher_id = gio::bus_watch_name_on_connection(
            &connection,
            WATCHER_BUS_NAME,
            gio::BusNameWatcherFlags::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _name, _owner| {
                    if this.torn_down.get() {
                        return;
                    }
                    this.watcher_gen.set(this.watcher_gen.get().wrapping_add(1));
                    this.watcher_present.set(true);
                    this.registered_with_watcher.set(false);
                    if this.name_owned.get() {
                        this.register_with_watcher();
                    }
                }
            ),
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |_conn, _name| {
                    this.watcher_gen.set(this.watcher_gen.get().wrapping_add(1));
                    this.watcher_present.set(false);
                    this.registered_with_watcher.set(false);
                    this.set_host_available(false);
                }
            ),
        );

        *self.handles.borrow_mut() = Some(BusHandles {
            connection,
            sni_reg: Some(sni_reg),
            menu_reg: Some(menu_reg),
            owner_id: Some(owner_id),
            watcher_id: Some(watcher_id),
            host_reg_sub: Some(host_reg_sub),
            host_unreg_sub: Some(host_unreg_sub),
        });
    }

    fn connection(&self) -> Option<gio::DBusConnection> {
        self.handles
            .borrow()
            .as_ref()
            .map(|handles| handles.connection.clone())
    }

    fn register_with_watcher(self: &Rc<Self>) {
        if self.torn_down.get() || !self.watcher_present.get() || !self.name_owned.get() {
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        let generation = self.watcher_gen.get();
        let params = (self.bus_name.as_str(),).to_variant();
        connection.call(
            Some(WATCHER_BUS_NAME),
            WATCHER_OBJECT_PATH,
            WATCHER_INTERFACE,
            "RegisterStatusNotifierItem",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() || this.watcher_gen.get() != generation {
                        return;
                    }
                    if result.is_err() {
                        this.registered_with_watcher.set(false);
                        this.set_host_available(false);
                        return;
                    }
                    this.registered_with_watcher.set(true);
                    this.query_host_registered(generation);
                }
            ),
        );
    }

    fn query_host_registered(self: &Rc<Self>, generation: u64) {
        if self.torn_down.get() || !self.watcher_present.get() {
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        let params = (WATCHER_INTERFACE, "IsStatusNotifierHostRegistered").to_variant();
        connection.call(
            Some(WATCHER_BUS_NAME),
            WATCHER_OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&params),
            Some(glib::VariantTy::new("(v)").expect("variant type")),
            gio::DBusCallFlags::NONE,
            5_000,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = this)]
                self,
                move |result| {
                    if this.torn_down.get() || this.watcher_gen.get() != generation {
                        return;
                    }
                    let available = result
                        .ok()
                        .and_then(|reply| reply.child_value(0).get::<glib::Variant>())
                        .and_then(|inner| inner.get::<bool>())
                        .unwrap_or(false);
                    this.set_host_available(available);
                }
            ),
        );
    }

    fn on_host_registered_signal(self: &Rc<Self>) {
        if self.torn_down.get() || !self.watcher_present.get() {
            return;
        }
        if self.registered_with_watcher.get() {
            self.set_host_available(true);
        } else if self.name_owned.get() {
            self.register_with_watcher();
        }
    }

    fn on_host_unregistered_signal(self: &Rc<Self>) {
        if self.torn_down.get() {
            return;
        }
        if !self.watcher_present.get() {
            self.set_host_available(false);
            return;
        }
        let generation = self.watcher_gen.get();
        self.query_host_registered(generation);
    }

    fn set_host_available(&self, available: bool) {
        let next = available && !self.torn_down.get();
        if self.host_available.replace(next) != next {
            let cb = self.callbacks.on_host_availability_changed.clone();
            cb(next);
        }
    }

    pub fn update_running_count(&self, count: usize) {
        let next_summary = format_status_summary(count);
        let prev_count = self.running_count.replace(count);
        let summary_changed = {
            let mut summary = self.status_summary.borrow_mut();
            if *summary == next_summary {
                false
            } else {
                *summary = next_summary.clone();
                true
            }
        };
        if prev_count == count && !summary_changed {
            return;
        }
        let revision = self.menu_revision.get().wrapping_add(1);
        self.menu_revision.set(revision);

        if self.torn_down.get() {
            return;
        }
        let Some(connection) = self.connection() else {
            return;
        };
        let _ = connection.emit_signal(None, SNI_OBJECT_PATH, SNI_INTERFACE, "NewTitle", None);
        let _ = connection.emit_signal(None, SNI_OBJECT_PATH, SNI_INTERFACE, "NewToolTip", None);
        let _ = connection.emit_signal(
            None,
            SNI_OBJECT_PATH,
            SNI_INTERFACE,
            "NewStatus",
            Some(&("Active",).to_variant()),
        );

        let mut changed_props = BTreeMap::<String, glib::Variant>::new();
        changed_props.insert("label".to_owned(), next_summary.to_variant());
        let updated: Vec<(i32, BTreeMap<String, glib::Variant>)> =
            vec![(MENU_ID_STATUS, changed_props)];
        let removed: Vec<(i32, Vec<String>)> = Vec::new();
        let _ = connection.emit_signal(
            None,
            MENU_OBJECT_PATH,
            MENU_INTERFACE,
            "ItemsPropertiesUpdated",
            Some(&(updated, removed).to_variant()),
        );
        let _ = connection.emit_signal(
            None,
            MENU_OBJECT_PATH,
            MENU_INTERFACE,
            "LayoutUpdated",
            Some(&(revision, MENU_ID_ROOT).to_variant()),
        );
    }

    fn icon_pixmap_list(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![self.icon_pixmap.clone()]
    }

    fn get_sni_property(&self, prop: &str) -> glib::Variant {
        match prop {
            "Category" => "ApplicationStatus".to_variant(),
            "Id" => APP_ID.to_variant(),
            "Title" => text(Key::AppTitle).to_variant(),
            "Status" => "Active".to_variant(),
            "IconName" => APP_ID.to_variant(),
            "IconPixmap" => self.icon_pixmap_list().to_variant(),
            "OverlayIconName" | "AttentionIconName" => "".to_variant(),
            "ItemIsMenu" => false.to_variant(),
            "Menu" => glib::variant::ObjectPath::try_from(MENU_OBJECT_PATH)
                .expect("menu object path")
                .to_variant(),
            "ToolTip" => (
                APP_ID,
                self.icon_pixmap_list(),
                text(Key::AppTitle),
                self.status_summary.borrow().clone(),
            )
                .to_variant(),
            _ => "".to_variant(),
        }
    }

    fn handle_sni_method(&self, method: &str, invocation: gio::DBusMethodInvocation) {
        match method {
            "Activate" | "SecondaryActivate" => {
                invocation.return_value(None);
                if !self.torn_down.get() {
                    let cb = self.callbacks.on_show_window.clone();
                    cb();
                }
            }
            "ContextMenu" | "Scroll" => {
                invocation.return_value(None);
            }
            _ => {
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "Unknown StatusNotifierItem method",
                );
            }
        }
    }

    fn get_menu_property(&self, prop: &str) -> glib::Variant {
        match prop {
            "Version" => 3u32.to_variant(),
            "TextDirection" => "ltr".to_variant(),
            "Status" => "normal".to_variant(),
            "IconThemePath" => Vec::<String>::new().to_variant(),
            _ => "".to_variant(),
        }
    }

    fn menu_item_properties(
        &self,
        id: i32,
        filter: &[String],
    ) -> Option<BTreeMap<String, glib::Variant>> {
        let mut props = BTreeMap::<String, glib::Variant>::new();
        match id {
            MENU_ID_ROOT => {
                props.insert("children-display".to_owned(), "submenu".to_variant());
            }
            MENU_ID_STATUS => {
                props.insert("type".to_owned(), "standard".to_variant());
                props.insert(
                    "label".to_owned(),
                    self.status_summary.borrow().clone().to_variant(),
                );
                props.insert("enabled".to_owned(), false.to_variant());
                props.insert("visible".to_owned(), true.to_variant());
            }
            MENU_ID_SEP_TOP | MENU_ID_SEP_BOTTOM => {
                props.insert("type".to_owned(), "separator".to_variant());
                props.insert("visible".to_owned(), true.to_variant());
            }
            MENU_ID_SHOW_WINDOW => {
                props.insert("type".to_owned(), "standard".to_variant());
                props.insert(
                    "label".to_owned(),
                    text(Key::TrayShowWindowMenu).to_variant(),
                );
                props.insert("enabled".to_owned(), true.to_variant());
                props.insert("visible".to_owned(), true.to_variant());
            }
            MENU_ID_OPEN_STATS => {
                props.insert("type".to_owned(), "standard".to_variant());
                props.insert(
                    "label".to_owned(),
                    text(Key::TrayOpenStatsMenu).to_variant(),
                );
                props.insert("enabled".to_owned(), true.to_variant());
                props.insert("visible".to_owned(), true.to_variant());
            }
            MENU_ID_QUIT => {
                props.insert("type".to_owned(), "standard".to_variant());
                props.insert("label".to_owned(), text(Key::QuitBtn).to_variant());
                props.insert("enabled".to_owned(), true.to_variant());
                props.insert("visible".to_owned(), true.to_variant());
            }
            _ => return None,
        }
        if !filter.is_empty() {
            props.retain(|key, _| filter.iter().any(|wanted| wanted == key));
        }
        Some(props)
    }

    fn build_layout_node(
        &self,
        id: i32,
        recursion_depth: i32,
        filter: &[String],
    ) -> Option<glib::Variant> {
        let props = self.menu_item_properties(id, filter)?;
        let children: Vec<glib::Variant> = if id == MENU_ID_ROOT && recursion_depth != 0 {
            let next_depth = if recursion_depth < 0 {
                -1
            } else {
                recursion_depth - 1
            };
            [
                MENU_ID_STATUS,
                MENU_ID_SEP_TOP,
                MENU_ID_SHOW_WINDOW,
                MENU_ID_OPEN_STATS,
                MENU_ID_SEP_BOTTOM,
                MENU_ID_QUIT,
            ]
            .into_iter()
            .filter_map(|child_id| self.build_layout_node(child_id, next_depth, filter))
            .collect()
        } else {
            Vec::new()
        };
        Some((id, props, children).to_variant())
    }

    fn is_known_menu_id(id: i32) -> bool {
        matches!(
            id,
            MENU_ID_ROOT
                | MENU_ID_STATUS
                | MENU_ID_SEP_TOP
                | MENU_ID_SHOW_WINDOW
                | MENU_ID_OPEN_STATS
                | MENU_ID_SEP_BOTTOM
                | MENU_ID_QUIT
        )
    }

    fn dispatch_menu_click(&self, id: i32) {
        if self.torn_down.get() {
            return;
        }
        match id {
            MENU_ID_SHOW_WINDOW => {
                let cb = self.callbacks.on_show_window.clone();
                cb();
            }
            MENU_ID_OPEN_STATS => {
                let cb = self.callbacks.on_open_stats.clone();
                cb();
            }
            MENU_ID_QUIT => {
                let cb = self.callbacks.on_request_quit.clone();
                cb();
            }
            _ => {}
        }
    }

    fn handle_menu_method(
        &self,
        method: &str,
        params: &glib::Variant,
        invocation: gio::DBusMethodInvocation,
    ) {
        match method {
            "GetLayout" => {
                let Some((parent_id, recursion_depth, property_names)) =
                    params.get::<(i32, i32, Vec<String>)>()
                else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid GetLayout arguments",
                    );
                    return;
                };
                let Some(layout) =
                    self.build_layout_node(parent_id, recursion_depth, &property_names)
                else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Unknown menu parentId",
                    );
                    return;
                };
                let reply =
                    glib::Variant::tuple_from_iter([self.menu_revision.get().to_variant(), layout]);
                invocation.return_value(Some(&reply));
            }
            "GetGroupProperties" => {
                let Some((ids, property_names)) = params.get::<(Vec<i32>, Vec<String>)>() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid GetGroupProperties arguments",
                    );
                    return;
                };
                let results: Vec<(i32, BTreeMap<String, glib::Variant>)> = ids
                    .into_iter()
                    .filter_map(|id| {
                        self.menu_item_properties(id, &property_names)
                            .map(|props| (id, props))
                    })
                    .collect();
                invocation.return_value(Some(&(results,).to_variant()));
            }
            "GetProperty" => {
                let Some((id, name)) = params.get::<(i32, String)>() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid GetProperty arguments",
                    );
                    return;
                };
                let filter = [name.clone()];
                let Some(mut props) = self.menu_item_properties(id, &filter) else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Unknown menu item id",
                    );
                    return;
                };
                let Some(value) = props.remove(&name) else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Unknown menu property",
                    );
                    return;
                };
                invocation.return_value(Some(&(value,).to_variant()));
            }
            "Event" => {
                let Some((id, event_id, _data, _timestamp)) =
                    params.get::<(i32, String, glib::Variant, u32)>()
                else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid Event arguments",
                    );
                    return;
                };
                invocation.return_value(None);
                if event_id == "clicked" {
                    self.dispatch_menu_click(id);
                }
            }
            "EventGroup" => {
                let Some((events,)) = params.get::<(Vec<(i32, String, glib::Variant, u32)>,)>()
                else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid EventGroup arguments",
                    );
                    return;
                };
                let mut clicked_ids = Vec::new();
                let mut id_errors = Vec::new();
                for (id, event_id, _data, _timestamp) in events {
                    if !Self::is_known_menu_id(id) {
                        id_errors.push(id);
                    } else if event_id == "clicked" {
                        clicked_ids.push(id);
                    }
                }
                invocation.return_value(Some(&(id_errors,).to_variant()));
                for id in clicked_ids {
                    self.dispatch_menu_click(id);
                }
            }
            "AboutToShow" => {
                let Some((id,)) = params.get::<(i32,)>() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid AboutToShow arguments",
                    );
                    return;
                };
                if !Self::is_known_menu_id(id) {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Unknown menu item id",
                    );
                    return;
                }
                invocation.return_value(Some(&(false,).to_variant()));
            }
            "AboutToShowGroup" => {
                let Some((ids,)) = params.get::<(Vec<i32>,)>() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid AboutToShowGroup arguments",
                    );
                    return;
                };
                let updates_needed: Vec<i32> = Vec::new();
                let id_errors: Vec<i32> = ids
                    .into_iter()
                    .filter(|&id| !Self::is_known_menu_id(id))
                    .collect();
                invocation.return_value(Some(&(updates_needed, id_errors).to_variant()));
            }
            _ => {
                invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "Unknown dbusmenu method",
                );
            }
        }
    }

    pub fn teardown(&self) {
        if self.torn_down.replace(true) {
            return;
        }
        self.watcher_gen.set(self.watcher_gen.get().wrapping_add(1));
        self.name_owned.set(false);
        self.watcher_present.set(false);
        self.registered_with_watcher.set(false);
        self.host_available.set(false);
        if let Some(mut handles) = self.handles.borrow_mut().take() {
            handles.host_reg_sub.take();
            handles.host_unreg_sub.take();
            if let Some(watcher_id) = handles.watcher_id.take() {
                gio::bus_unwatch_name(watcher_id);
            }
            if let Some(owner_id) = handles.owner_id.take() {
                gio::bus_unown_name(owner_id);
            }
            if let Some(reg) = handles.menu_reg.take() {
                let _ = handles.connection.unregister_object(reg);
            }
            if let Some(reg) = handles.sni_reg.take() {
                let _ = handles.connection.unregister_object(reg);
            }
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.teardown();
    }
}
