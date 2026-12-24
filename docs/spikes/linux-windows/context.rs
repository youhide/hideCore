// ctx SOCKET: asks the compositor for a listener of its own, for clients that it is to trust less.
use std::os::{fd::AsFd, unix::net::UnixListener};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, globals::{GlobalListContents, registry_queue_init}, protocol::wl_registry};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1::WpSecurityContextManagerV1 as Manager, wp_security_context_v1::WpSecurityContextV1 as Context};
struct State;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: Manager);
delegate_noop!(State: Context);
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let place = std::env::args().nth(1).unwrap();
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let manager: Manager = globals.bind(&queue.handle(), 1..=1, ())?;
    let _ = std::fs::remove_file(&place);
    let listener = UnixListener::bind(&place)?;
    let (theirs, _ours) = rustix::pipe::pipe()?;
    let context = manager.create_listener(listener.as_fd(), theirs.as_fd(), &queue.handle(), ());
    context.set_sandbox_engine("io.github.youhide.hidecore".into());
    context.set_app_id("machine".into());
    context.set_instance_id("1".into());
    context.commit();
    queue.roundtrip(&mut State)?;
    println!("listening");
    if std::env::args().nth(2).is_some() { return Ok(()); }
    loop { std::thread::park() }
}
