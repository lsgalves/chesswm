// SPDX-License-Identifier: GPL-2.0-or-later
//! Optional global keyboard shortcuts (X11 key grabs) handled by the daemon.

use std::collections::HashMap;
use std::sync::Mutex;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use winit::event_loop::EventLoopProxy;

use crate::config::HotkeyConfig;
use crate::daemon::UserEvent;

/// Registers the shortcuts. The returned manager must be kept alive.
pub fn setup(cfg: &HotkeyConfig, proxy: EventLoopProxy<UserEvent>) -> Option<GlobalHotKeyManager> {
    let specs = [(&cfg.toggle, UserEvent::Toggle), (&cfg.show, UserEvent::Show), (&cfg.hide, UserEvent::Hide)];
    if specs.iter().all(|(s, _)| s.trim().is_empty()) {
        return None;
    }
    let manager = match GlobalHotKeyManager::new() {
        Ok(m) => m,
        Err(e) => {
            crate::log!("atalhos globais indisponíveis: {e}");
            return None;
        }
    };
    let mut actions = HashMap::new();
    for (spec, ev) in specs {
        let spec = spec.trim();
        if spec.is_empty() {
            continue;
        }
        match spec.parse::<HotKey>() {
            Ok(hk) => match manager.register(hk) {
                Ok(()) => {
                    crate::log!("atalho global {spec} → {ev:?}");
                    actions.insert(hk.id(), ev);
                }
                Err(e) => crate::log!("não foi possível registrar o atalho {spec} (já está em uso?): {e}"),
            },
            Err(e) => crate::log!("atalho inválido `{spec}`: {e}"),
        }
    }
    if actions.is_empty() {
        return None;
    }
    let proxy = Mutex::new(proxy);
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            if let Some(ev) = actions.get(&e.id) {
                if let Ok(p) = proxy.lock() {
                    let _ = p.send_event(ev.clone());
                }
            }
        }
    }));
    Some(manager)
}
