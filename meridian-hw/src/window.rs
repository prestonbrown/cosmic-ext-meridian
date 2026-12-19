//! Keeps the app's window in view. Wayland apps cannot place their own windows, but COSMIC
//! lets an app outside a sandbox send a window to another display.

use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use cosmic_client_toolkit::cosmic_protocols::toplevel_info::v1::client::zcosmic_toplevel_handle_v1::State;
use cosmic_client_toolkit::cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1::ZcosmicToplelevelManagementCapabilitiesV1 as Capability;
use cosmic_client_toolkit::toplevel_info::{ToplevelInfoHandler, ToplevelInfoState};
use cosmic_client_toolkit::toplevel_management::{ToplevelManagerHandler, ToplevelManagerState};
use cosmic_client_toolkit::workspace::{WorkspaceGroup, WorkspaceHandler, WorkspaceState};
use cosmic_client_toolkit::{delegate_toplevel_info, delegate_toplevel_manager, delegate_workspace};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability as SeatCapability, SeatHandler, SeatState};
use smithay_client_toolkit::{delegate_output, delegate_registry, delegate_seat, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_seat};
use wayland_client::{Connection, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1;

/// Sends the windows of `app_id` that are on the output named `connector` to another output,
/// and keeps the keyboard in the one that has it. Returns how many moved: none when there is no other
/// output, or the compositor does not offer this.
pub fn move_off(app_id: &str, connector: &str) -> Result<usize> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let registry = RegistryState::new(&globals);
    let (Some(toplevels), Some(manager)) = (
        ToplevelInfoState::try_new(&registry, &qh),
        ToplevelManagerState::try_new(&registry, &qh),
    ) else {
        return Ok(0);
    };
    let mut app = App {
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        workspaces: WorkspaceState::new(&registry, &qh),
        toplevels,
        manager,
        can_move: false,
        registry,
    };
    // COSMIC tells a window's name first and its workspace a moment later.
    for _ in 0..20 {
        queue.roundtrip(&mut app)?;
        if app.found(app_id) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !app.can_move || app.manager.manager.version() < MOVE_SINCE {
        return Ok(0);
    }
    let moved = app.move_off(app_id, connector)?;
    queue.roundtrip(&mut app)?;
    Ok(moved)
}

/// The version of the window manager protocol that has `move_to_ext_workspace`.
const MOVE_SINCE: u32 = 4;

struct App {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    workspaces: WorkspaceState,
    toplevels: ToplevelInfoState,
    manager: ToplevelManagerState,
    can_move: bool,
}

impl App {
    /// Whether everything a move needs to know has arrived.
    fn found(&self, app_id: &str) -> bool {
        let mut windows = self.toplevels.toplevels().filter(|t| t.app_id == app_id);
        self.can_move
            && self.workspaces.workspace_groups().next().is_some()
            && windows.any(|t| t.cosmic_toplevel.is_some() && !t.workspace.is_empty())
    }

    fn move_off(&self, app_id: &str, connector: &str) -> Result<usize> {
        let shows = |group: &WorkspaceGroup| {
            let name = |o| self.outputs.info(o).and_then(|i| i.name);
            group.outputs.iter().any(|o| name(o).as_deref() == Some(connector))
        };
        let Some(from) = self.workspaces.workspace_groups().find(|g| shows(g)) else {
            return Ok(0);
        };
        let visible = self.workspaces.workspace_groups().filter(|g| !shows(g)).find_map(|g| {
            let output = g.outputs.first()?;
            let workspace = g.workspaces.iter().find(|w| {
                let info = self.workspaces.workspace_info(w);
                info.is_some_and(|w| w.state.contains(ext_workspace_handle_v1::State::Active))
            })?;
            Some((output, workspace))
        });
        let Some((output, workspace)) = visible else {
            return Ok(0);
        };
        let seat = self.seats.seats().next().context("there is no seat")?;
        let windows = self
            .toplevels
            .toplevels()
            .filter(|t| t.app_id == app_id && t.workspace.iter().any(|w| from.workspaces.contains(w)))
            .filter(|t| !t.state.contains(&State::Minimized))
            .filter_map(|t| Some((t.cosmic_toplevel.as_ref()?, t.state.contains(&State::Activated))));
        let mut moved = 0;
        for (window, has_keyboard) in windows {
            self.manager.manager.move_to_ext_workspace(window, workspace, output);
            // The move drops the keyboard. A window that did not have it must not take it.
            if has_keyboard {
                self.manager.manager.activate(window, &seat);
            }
            moved += 1;
        }
        Ok(moved)
    }
}

impl ToplevelManagerHandler for App {
    fn toplevel_manager_state(&mut self) -> &mut ToplevelManagerState {
        &mut self.manager
    }
    fn capabilities(&mut self, _: &Connection, _: &QueueHandle<Self>, offered: Vec<WEnum<Capability>>) {
        // COSMIC announces both kinds of move under the older name.
        self.can_move = [Capability::MoveToWorkspace, Capability::MoveToExtWorkspace]
            .iter()
            .any(|c| offered.contains(&WEnum::Value(*c)));
    }
}

impl ToplevelInfoHandler for App {
    fn toplevel_info_state(&mut self) -> &mut ToplevelInfoState {
        &mut self.toplevels
    }
    fn new_toplevel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ExtForeignToplevelHandleV1) {}
    fn update_toplevel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ExtForeignToplevelHandleV1) {}
    fn toplevel_closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &ExtForeignToplevelHandleV1) {}
}

impl WorkspaceHandler for App {
    fn workspace_state(&mut self) -> &mut WorkspaceState {
        &mut self.workspaces
    }
    fn done(&mut self) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: SeatCapability) {}
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: SeatCapability) {}
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_output!(App);
delegate_registry!(App);
delegate_seat!(App);
delegate_toplevel_info!(App);
delegate_toplevel_manager!(App);
delegate_workspace!(App);
