//! The `Backend` QML singleton: the message list model plus the app state.
//!
//! It forwards user actions to the core engine and applies the engine's events
//! on the Qt thread.

use core::pin::Pin;

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{
    QByteArray, QHash, QHashPair_i32_QByteArray, QList, QModelIndex, QString, QStringList, QVariant,
};
use gotibell_core::{Command, ConnState, EngineHandle, Event, MessageView, MissedPolicy, TrayIcon};

use crate::app::ffi as app;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++Qt" {
        include!(<QtCore/QAbstractListModel>);
        #[qobject]
        type QAbstractListModel;
    }

    unsafe extern "C++" {
        include!("cxx-qt-lib/qhash.h");
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
        include!("cxx-qt-lib/qvariant.h");
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qmodelindex.h");
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qlist.h");
        type QList_i32 = cxx_qt_lib::QList<i32>;
    }

    #[auto_cxx_name]
    extern "RustQt" {
        #[qobject]
        #[base = QAbstractListModel]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, conn_state)]
        #[qproperty(QString, conn_detail)]
        #[qproperty(QString, server_url)]
        #[qproperty(QString, certificate)]
        #[qproperty(QString, missed_policy, READ, NOTIFY)]
        #[qproperty(QString, sign_in_error)]
        #[qproperty(bool, signing_in)]
        #[qproperty(bool, autostart, READ, NOTIFY)]
        #[qproperty(QString, tray_icon, READ, NOTIFY)]
        #[qproperty(bool, tray_plain, READ, NOTIFY)]
        #[qproperty(bool, paused, READ, NOTIFY)]
        #[qproperty(bool, has_more)]
        #[qproperty(i32, unread)]
        type Backend = super::BackendRust;
    }

    impl cxx_qt::Threading for Backend {}
    impl cxx_qt::Initialize for Backend {}

    #[auto_cxx_name]
    extern "RustQt" {
        #[qsignal]
        fn action_failed(self: Pin<&mut Backend>, message: &QString);
        #[qsignal]
        fn toggle_popup_requested(self: Pin<&mut Backend>, x: i32, y: i32);
        #[qsignal]
        fn show_list_requested(self: Pin<&mut Backend>);
        #[qsignal]
        fn show_settings_requested(self: Pin<&mut Backend>);

        #[qinvokable]
        fn sign_in(
            self: Pin<&mut Backend>,
            url: &QString,
            token: &QString,
            self_signed: bool,
            autostart: bool,
        );
        #[qinvokable]
        fn sign_out(self: Pin<&mut Backend>);
        #[qinvokable]
        fn refresh(self: &Backend);
        #[qinvokable]
        fn load_more(self: &Backend);
        #[qinvokable]
        fn delete_message(self: &Backend, id: i64);
        #[qinvokable]
        fn clear_all(self: &Backend);
        #[qinvokable]
        fn mark_all_read(self: &Backend);
        /// Opening the list marks everything read, but the rows keep their
        /// marker until the user leaves the list. This removes the markers.
        #[qinvokable]
        fn clear_new_marks(self: Pin<&mut Backend>);
        /// Escapes text that may come from the server for
        /// `Kirigami.InlineMessage`, which would show any HTML in it.
        #[qinvokable]
        fn to_inline_text(self: &Backend, text: &QString) -> QString;
        #[qinvokable]
        fn set_missed_policy(self: &Backend, policy: &QString);
        #[qinvokable]
        fn set_autostart(self: &Backend, enabled: bool);
        /// `icon` is a `TrayIcon` name.
        #[qinvokable]
        fn set_tray_icon(self: &Backend, icon: &QString);
        #[qinvokable]
        fn set_tray_plain(self: &Backend, plain: bool);
        #[qinvokable]
        fn set_paused(self: &Backend, paused: bool);
    }

    #[auto_cxx_name]
    extern "RustQt" {
        #[qinvokable]
        #[cxx_override]
        fn data(self: &Backend, index: &QModelIndex, role: i32) -> QVariant;
        #[qinvokable]
        #[cxx_override]
        fn role_names(self: &Backend) -> QHash_i32_QByteArray;
        #[qinvokable]
        #[cxx_override]
        fn row_count(self: &Backend, parent: &QModelIndex) -> i32;
    }

    #[auto_cxx_name]
    unsafe extern "RustQt" {
        #[inherit]
        #[qsignal]
        fn data_changed(
            self: Pin<&mut Backend>,
            top_left: &QModelIndex,
            bottom_right: &QModelIndex,
            roles: &QList_i32,
        );
        #[inherit]
        fn index(self: &Backend, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
    }

    #[auto_cxx_name]
    extern "RustQt" {
        /// # Safety
        /// Must be followed by `end_insert_rows`.
        #[inherit]
        unsafe fn begin_insert_rows(
            self: Pin<&mut Backend>,
            parent: &QModelIndex,
            first: i32,
            last: i32,
        );
        /// # Safety
        /// Must follow `begin_insert_rows`.
        #[inherit]
        unsafe fn end_insert_rows(self: Pin<&mut Backend>);
        /// # Safety
        /// Must be followed by `end_remove_rows`.
        #[inherit]
        unsafe fn begin_remove_rows(
            self: Pin<&mut Backend>,
            parent: &QModelIndex,
            first: i32,
            last: i32,
        );
        /// # Safety
        /// Must follow `begin_remove_rows`.
        #[inherit]
        unsafe fn end_remove_rows(self: Pin<&mut Backend>);
        /// # Safety
        /// Must be followed by `end_reset_model`.
        #[inherit]
        unsafe fn begin_reset_model(self: Pin<&mut Backend>);
        /// # Safety
        /// Must follow `begin_reset_model`.
        #[inherit]
        unsafe fn end_reset_model(self: Pin<&mut Backend>);
    }
}

/// `Qt::UserRole`; custom roles start here.
const USER_ROLE: i32 = 0x0100;
/// Role names in role order. They match the required properties in `MessageDelegate.qml`.
const ROLES: [&str; 11] = [
    "messageId",
    "messageTitle",
    "html",
    "plain",
    "images",
    "clickUrl",
    "appName",
    "iconUrl",
    "date",
    "priority",
    "unread",
];
const UNREAD_ROLE: i32 = USER_ROLE + ROLES.len() as i32 - 1;

/// `ab12…` as `AB:12:…`, the form that other programs show.
fn readable(fingerprint: &str) -> String {
    let pairs: Vec<_> = fingerprint
        .as_bytes()
        .chunks(2)
        .map(String::from_utf8_lossy)
        .collect();
    pairs.join(":").to_uppercase()
}

pub struct BackendRust {
    conn_state: QString,
    conn_detail: QString,
    server_url: QString,
    /// Fingerprint of the accepted self-signed certificate, formatted for reading.
    certificate: QString,
    missed_policy: QString,
    sign_in_error: QString,
    signing_in: bool,
    autostart: bool,
    tray_icon: QString,
    tray_plain: bool,
    paused: bool,
    has_more: bool,
    unread: i32,
    /// The first-run check box, applied once the sign-in has worked.
    autostart_choice: Option<bool>,
    rows: Vec<MessageView>,
    engine: Option<EngineHandle>,
    tray: Option<gotibell_core::tray::TrayHandle>,
}

impl Default for BackendRust {
    fn default() -> Self {
        Self {
            // The engine reports the real state right after it starts.
            conn_state: QString::from("connecting"),
            conn_detail: QString::default(),
            server_url: QString::default(),
            certificate: QString::default(),
            missed_policy: QString::from("smart"),
            sign_in_error: QString::default(),
            signing_in: false,
            autostart: false,
            tray_icon: QString::from(TrayIcon::default().name()),
            tray_plain: false,
            paused: false,
            has_more: false,
            unread: 0,
            autostart_choice: None,
            rows: Vec::new(),
            engine: None,
            tray: None,
        }
    }
}

impl Drop for BackendRust {
    fn drop(&mut self) {
        if let Some(tray) = self.tray.take() {
            tray.shutdown();
        }
        if let Some(engine) = self.engine.take() {
            engine.send(Command::Shutdown);
            // Waits until the state file is written.
            engine.join();
        }
    }
}

impl cxx_qt::Initialize for qobject::Backend {
    fn initialize(mut self: Pin<&mut Self>) {
        let startup = crate::startup::take();

        let qt = self.qt_thread();
        let engine = gotibell_core::spawn(
            startup.paths,
            startup.secrets,
            startup.notifier,
            move |event| {
                // Fails only while the app is shutting down.
                let _ = qt.queue(move |backend| backend.apply(event));
            },
        );

        let qt = self.qt_thread();
        let tray = gotibell_core::tray::spawn(crate::startup::icon_path(), move |event| {
            let _ = qt.queue(move |backend| backend.tray_event(event));
        })
        .inspect_err(|error| eprintln!("gotibell-kde: {error}"))
        .ok();

        let qt = self.qt_thread();
        let show_requests = startup.show_requests;
        std::thread::spawn(move || {
            for token in show_requests {
                let shown = qt.queue(move |backend| {
                    app::set_activation_token(token.as_deref().unwrap_or_default());
                    backend.show_list_requested();
                });
                if shown.is_err() {
                    break;
                }
            }
        });

        if startup.show_window {
            // Queued, because the QML that listens is still being created.
            let _ = self
                .qt_thread()
                .queue(|backend| backend.show_list_requested());
        }

        let mut state = self.as_mut().rust_mut();
        state.engine = Some(engine);
        state.tray = tray;
    }
}

impl qobject::Backend {
    fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    pub fn sign_in(
        mut self: Pin<&mut Self>,
        url: &QString,
        token: &QString,
        self_signed: bool,
        autostart: bool,
    ) {
        self.as_mut().set_sign_in_error(QString::default());
        self.as_mut().set_signing_in(true);
        self.as_mut().rust_mut().autostart_choice = Some(autostart);
        self.send(Command::SignIn {
            url: url.to_string(),
            token: token.to_string(),
            self_signed,
        });
    }

    pub fn sign_out(mut self: Pin<&mut Self>) {
        self.as_mut().set_sign_in_error(QString::default());
        self.as_mut().rust_mut().autostart_choice = None;
        self.send(Command::SignOut);
    }

    pub fn refresh(&self) {
        self.send(Command::Refresh);
    }

    pub fn load_more(&self) {
        self.send(Command::LoadMore);
    }

    pub fn delete_message(&self, id: i64) {
        self.send(Command::Delete(id));
    }

    pub fn clear_all(&self) {
        self.send(Command::ClearAll);
    }

    pub fn mark_all_read(&self) {
        self.send(Command::MarkAllRead);
    }

    pub fn to_inline_text(&self, text: &QString) -> QString {
        let text = text
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        // The tag makes Qt treat it as HTML, so that it decodes the entities.
        QString::from(&format!("<span>{text}</span>"))
    }

    pub fn set_missed_policy(&self, policy: &QString) {
        let policy = match policy.to_string().as_str() {
            "summary" => MissedPolicy::Summary,
            "none" => MissedPolicy::None,
            _ => MissedPolicy::Smart,
        };
        self.send(Command::SetMissed(policy));
    }

    pub fn set_autostart(&self, enabled: bool) {
        self.send(Command::SetAutostart(enabled));
    }

    pub fn set_tray_icon(&self, icon: &QString) {
        if let Some(icon) = TrayIcon::from_name(&icon.to_string()) {
            self.send(Command::SetTrayIcon(icon));
        }
    }

    pub fn set_tray_plain(&self, plain: bool) {
        self.send(Command::SetTrayPlain(plain));
    }

    pub fn set_paused(&self, paused: bool) {
        self.send(Command::SetPaused(paused));
    }

    fn tray_event(self: Pin<&mut Self>, event: gotibell_core::tray::TrayEvent) {
        use gotibell_core::tray::TrayEvent;
        match event {
            TrayEvent::Activate {
                x,
                y,
                activation_token,
            } => {
                // Then the click shows the window. The popup would not use up the
                // token, and the next window would get it when it is out of date.
                if self.conn_state == QString::from("signedOut") {
                    app::set_activation_token(activation_token.as_deref().unwrap_or_default());
                }
                self.toggle_popup_requested(x, y);
            }
            TrayEvent::OpenSettings => self.show_settings_requested(),
            TrayEvent::TogglePause => self.send(Command::SetPaused(!self.paused)),
            TrayEvent::Quit => app::quit(),
        }
    }

    fn apply(mut self: Pin<&mut Self>, event: Event) {
        match event {
            Event::State(state) => self.apply_state(state),
            Event::SignInFailed(message) => {
                self.as_mut().rust_mut().autostart_choice = None;
                self.as_mut().set_signing_in(false);
                self.set_sign_in_error(QString::from(&message));
            }
            Event::Reset { messages, has_more } => {
                self.as_mut().reset_rows(messages);
                self.set_has_more(has_more);
            }
            Event::Added(message) => self.insert_rows(0, vec![message]),
            Event::Appended { messages, has_more } => {
                let end = self.rows.len();
                self.as_mut().insert_rows(end, messages);
                self.set_has_more(has_more);
            }
            Event::Removed(id) => self.remove_row(id),
            // See `clear_new_marks`.
            Event::AllRead => {}
            Event::Unread(count) => {
                if let Some(tray) = &self.tray {
                    tray.set_unread(count);
                }
                self.set_unread(i32::try_from(count).unwrap_or(i32::MAX));
            }
            Event::Paused(paused) => {
                if let Some(tray) = &self.tray {
                    tray.set_paused(paused);
                }
                if self.paused != paused {
                    self.as_mut().rust_mut().paused = paused;
                    self.paused_changed();
                }
            }
            Event::Settings(settings) => {
                // A server URL means that the sign-in was accepted.
                if !settings.server_url.is_empty()
                    && let Some(autostart) = self.as_mut().rust_mut().autostart_choice.take()
                {
                    self.send(Command::SetAutostart(autostart));
                }
                self.as_mut()
                    .set_server_url(QString::from(&settings.server_url));
                let fingerprint = settings.certificate.as_deref().unwrap_or_default();
                app::trust_certificate(&settings.server_url, fingerprint);
                self.as_mut()
                    .set_certificate(QString::from(&readable(fingerprint)));
                let policy = QString::from(match settings.missed {
                    MissedPolicy::Smart => "smart",
                    MissedPolicy::Summary => "summary",
                    MissedPolicy::None => "none",
                });
                // Notify even when nothing changed, so that a check box whose
                // change failed goes back to the real value.
                self.as_mut().rust_mut().missed_policy = policy;
                self.as_mut().missed_policy_changed();
                self.as_mut().rust_mut().autostart = settings.autostart;
                self.as_mut().autostart_changed();
                if let Some(tray) = &self.tray {
                    tray.set_icon(settings.tray_icon, settings.tray_plain);
                }
                self.as_mut().rust_mut().tray_icon = QString::from(settings.tray_icon.name());
                self.as_mut().tray_icon_changed();
                self.as_mut().rust_mut().tray_plain = settings.tray_plain;
                self.tray_plain_changed();
            }
            Event::ActionFailed(message) => self.action_failed(&QString::from(&message)),
            Event::OpenList { activation_token } => {
                app::set_activation_token(activation_token.as_deref().unwrap_or_default());
                self.show_list_requested();
            }
            Event::OpenUrl {
                url,
                activation_token,
            } => app::open_url(&url, activation_token.as_deref().unwrap_or_default()),
        }
    }

    fn apply_state(mut self: Pin<&mut Self>, state: ConnState) {
        if let Some(tray) = &self.tray {
            tray.set_state(state.clone());
        }
        let (name, detail) = match state {
            ConnState::SignedOut => ("signedOut", String::new()),
            ConnState::Connecting => ("connecting", String::new()),
            ConnState::Online => ("online", String::new()),
            ConnState::Offline { reason } => ("offline", reason),
            ConnState::AuthFailed => ("authFailed", String::new()),
        };
        if name != "connecting" {
            self.as_mut().set_signing_in(false);
        }
        self.as_mut().set_conn_detail(QString::from(&detail));
        self.set_conn_state(QString::from(name));
    }

    fn reset_rows(mut self: Pin<&mut Self>, mut rows: Vec<MessageView>) {
        for row in &mut rows {
            row.unread |= self.rows.iter().any(|old| old.id == row.id && old.unread);
        }
        // SAFETY: begin and end are paired around the change.
        unsafe {
            self.as_mut().begin_reset_model();
            self.as_mut().rust_mut().rows = rows;
            self.end_reset_model();
        }
    }

    fn insert_rows(mut self: Pin<&mut Self>, at: usize, rows: Vec<MessageView>) {
        if rows.is_empty() {
            return;
        }
        let last = at + rows.len() - 1;
        // SAFETY: begin and end are paired around the change.
        unsafe {
            self.as_mut()
                .begin_insert_rows(&QModelIndex::default(), at as i32, last as i32);
            self.as_mut().rust_mut().rows.splice(at..at, rows);
            self.end_insert_rows();
        }
    }

    fn remove_row(mut self: Pin<&mut Self>, id: i64) {
        let Some(at) = self.rows.iter().position(|row| row.id == id) else {
            return;
        };
        // SAFETY: begin and end are paired around the change.
        unsafe {
            self.as_mut()
                .begin_remove_rows(&QModelIndex::default(), at as i32, at as i32);
            self.as_mut().rust_mut().rows.remove(at);
            self.end_remove_rows();
        }
    }

    pub fn clear_new_marks(mut self: Pin<&mut Self>) {
        if !self.rows.iter().any(|row| row.unread) {
            return;
        }
        for row in &mut self.as_mut().rust_mut().rows {
            row.unread = false;
        }
        let parent = QModelIndex::default();
        let first = self.index(0, 0, &parent);
        let last = self.index(self.rows.len() as i32 - 1, 0, &parent);
        let mut roles = QList::<i32>::default();
        roles.append(UNREAD_ROLE);
        self.data_changed(&first, &last, &roles);
    }

    pub fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let Some(row) = usize::try_from(index.row())
            .ok()
            .and_then(|at| self.rows.get(at))
        else {
            return QVariant::default();
        };
        let text = |value: &str| QVariant::from(&QString::from(value));
        let name = usize::try_from(role - USER_ROLE)
            .ok()
            .and_then(|at| ROLES.get(at));
        match name.copied() {
            Some("messageId") => QVariant::from(&row.id),
            Some("messageTitle") => text(&row.title),
            Some("html") => text(&row.html),
            Some("plain") => text(&row.plain),
            Some("images") => {
                let mut images = QStringList::default();
                for image in &row.images {
                    images.append(QString::from(image));
                }
                QVariant::from(&images)
            }
            Some("clickUrl") => text(row.click_url.as_deref().unwrap_or_default()),
            Some("appName") => text(&row.app_name),
            Some("iconUrl") => text(row.icon_url.as_deref().unwrap_or_default()),
            Some("date") => text(&row.date),
            Some("priority") => {
                QVariant::from(&(row.priority.clamp(i32::MIN.into(), i32::MAX.into()) as i32))
            }
            Some("unread") => QVariant::from(&row.unread),
            _ => QVariant::default(),
        }
    }

    pub fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        let mut names = QHash::<QHashPair_i32_QByteArray>::default();
        for (role, name) in (USER_ROLE..).zip(ROLES) {
            names.insert(role, QByteArray::from(name));
        }
        names
    }

    pub fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            0
        } else {
            self.rows.len() as i32
        }
    }
}
