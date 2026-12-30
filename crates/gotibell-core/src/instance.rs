//! Single instance through a D-Bus name. A second launch asks the first one to
//! show its window, using `org.freedesktop.Application.Activate`.

use std::collections::HashMap;
use std::sync::{Arc, mpsc};

use tokio::sync::oneshot;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::{OwnedVariant, Variant};

use crate::APP_ID;

/// Receives the activation token of the second launch, if it had one.
type ShowHandler = Arc<dyn Fn(Option<String>) + Send + Sync>;

#[derive(Debug)]
pub enum Instance {
    /// This process owns the name. Keep the guard for as long as it runs.
    Primary(InstanceGuard),
    /// Another instance was asked to show its window; this one should exit.
    AlreadyRunning,
}

/// Releases the bus name when dropped.
#[derive(Debug)]
pub struct InstanceGuard {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Application {
    on_show: ShowHandler,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform_data: HashMap<String, OwnedVariant>) {
        let token = ["activation-token", "desktop-startup-id"]
            .iter()
            .filter_map(|key| platform_data.get(*key))
            .find_map(|value| value.downcast_ref::<String>().ok());
        (self.on_show)(token);
    }
}

fn object_path() -> String {
    format!("/{}", APP_ID.replace('.', "/"))
}

async fn claim(on_show: ShowHandler) -> zbus::Result<Option<zbus::Connection>> {
    let connection = zbus::connection::Builder::session()
        .serve_at(object_path(), Application { on_show })
        .build()
        .await?;
    let reply = DBusProxy::new(&connection)
        .await?
        .request_name(APP_ID.try_into()?, RequestNameFlags::DO_NOT_QUEUE.into())
        .await?;
    if matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        return Ok(Some(connection));
    }
    let token = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    let mut data: HashMap<&str, Variant<'_>> = HashMap::new();
    if let Some(token) = &token {
        data.insert("activation-token", Variant::from(token.as_str()));
    }
    connection
        .call_method(
            Some(APP_ID),
            object_path().as_str(),
            Some("org.freedesktop.Application"),
            "Activate",
            &(data,),
        )
        .await?;
    Ok(None)
}

/// Acquires the name [`APP_ID`] on the session bus. `on_show` runs on a
/// private thread and must not block.
pub fn acquire(
    on_show: impl Fn(Option<String>) + Send + Sync + 'static,
) -> Result<Instance, String> {
    let (report, result) = mpsc::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    let on_show: ShowHandler = Arc::new(on_show);
    let thread = std::thread::Builder::new()
        .name("gotibell-instance".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = report.send(Err(e.to_string()));
                    return;
                }
            };
            runtime.block_on(async {
                match claim(on_show).await {
                    Ok(Some(connection)) => {
                        let _ = report.send(Ok(true));
                        let _ = stopped.await;
                        let _ = connection.close().await;
                    }
                    Ok(None) => {
                        let _ = report.send(Ok(false));
                    }
                    Err(e) => {
                        let _ = report.send(Err(e.to_string()));
                    }
                }
            });
        })
        .map_err(|e| e.to_string())?;
    match result.recv() {
        Ok(Ok(true)) => Ok(Instance::Primary(InstanceGuard {
            stop: Some(stop),
            thread: Some(thread),
        })),
        Ok(Ok(false)) => Ok(Instance::AlreadyRunning),
        Ok(Err(e)) => Err(format!("Cannot use the session bus: {e}")),
        Err(_) => Err("Cannot use the session bus".into()),
    }
}
