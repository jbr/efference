//! The rooms provider as the toolbox holds it (docs/rooms.md): `rooms__list`, `rooms__join`,
//! `rooms__leave`, `rooms__post`, `rooms__history`.
//!
//! The verbs and their state sit above the toolbox — a session's own room state in
//! `clients`, an external mount's in the same place over the control channel — so the
//! toolbox names neither. [`Provider::Rooms`] holds the in-process
//! server over any [`RoomsControl`], its types erased like the session-control server's.

use super::*;
use std::pin::Pin;

/// The room verbs' state, as a toolbox mounts it (docs/rooms.md): the verb set the toolbox
/// lists, and the identity the host attributes a call to.
pub trait RoomsControl: Clone + Send + Sync + 'static {
    /// The verbs, mounted under `rooms__<verb>`.
    type Verbs: AsToolsList + Dispatch<Self>;
}

/// An [`McpServer`] over a [`RoomsControl`], its types erased, so the toolbox names neither
/// the verbs nor their state (docs/rooms.md). A call's future is boxed here, as the
/// session-control server's is.
pub trait RoomServer: Send + Sync {
    /// The wire definitions, namespaced.
    fn definitions(&self) -> &[ToolDefinition];
    /// Drop the tools `enabled` refuses; whether any remain.
    fn retain_enabled(&mut self, enabled: &dyn Fn(&str) -> bool) -> bool;
    /// Whether this server owns the named tool.
    fn handles(&self, name: &str) -> bool;
    /// This server's entry for `name`.
    fn schema(&self, name: &str) -> Option<&McpTool>;
    /// Dispatch one call.
    fn run_call<'a>(
        &'a self,
        name: &'a str,
        input: &'a Value,
    ) -> Pin<Box<dyn Future<Output = RawResult> + Send + 'a>>;
}

/// The in-process server over `rooms`, its types erased: the namespaced verb set, ready to
/// mount.
pub fn room_server<Control: RoomsControl>(rooms: Control) -> Box<dyn RoomServer> {
    let server: McpServer<Control, Control::Verbs> =
        McpServer::from_state_namespaced(rooms, &[], crate::record::names::tools::ROOMS_NAMESPACE);
    Box::new(server)
}

impl<Control: RoomsControl> RoomServer for McpServer<Control, Control::Verbs> {
    fn definitions(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    fn retain_enabled(&mut self, enabled: &dyn Fn(&str) -> bool) -> bool {
        McpServer::retain_enabled(self, &enabled)
    }

    fn handles(&self, name: &str) -> bool {
        McpServer::handles(self, name)
    }

    fn schema(&self, name: &str) -> Option<&McpTool> {
        McpServer::schema(self, name)
    }

    fn run_call<'a>(
        &'a self,
        name: &'a str,
        input: &'a Value,
    ) -> Pin<Box<dyn Future<Output = RawResult> + Send + 'a>> {
        Box::pin(McpServer::run_call(self, name, input))
    }
}
