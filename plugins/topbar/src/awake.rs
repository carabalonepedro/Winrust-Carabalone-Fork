//! Keeps the PC and display awake via SetThreadExecutionState,
//! replacing PowerToys Always Awake with zero extra background processes or RAM.
use crate::{Opt, opt, set_opt};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, EXECUTION_STATE, SetThreadExecutionState,
};
use winrust_common::t;

/// Last state applied on the bar's UI thread (`0` = off, `1` = awake, `u8::MAX` = untouched).
static APPLIED: AtomicU8 = AtomicU8::new(u8::MAX);

pub(crate) fn active() -> bool {
    opt(Opt::KeepAwake) != 0
}

pub(crate) fn flags(on: bool) -> EXECUTION_STATE {
    if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS }
}

/// Applies the current state on the calling (UI) thread whenever it changed.
pub(crate) fn sync() {
    let on = active();
    let want = u8::from(on);
    if APPLIED.load(Relaxed) == want {
        return;
    }
    unsafe {
        if SetThreadExecutionState(flags(on)) != 0 {
            APPLIED.store(want, Relaxed);
        }
    }
}

/// Releases the execution-state request cleanly when the bar exits.
pub(crate) fn release() {
    if APPLIED.load(Relaxed) == 1 && unsafe { SetThreadExecutionState(ES_CONTINUOUS) } != 0 {
        APPLIED.store(0, Relaxed);
    }
}

pub(crate) fn toggle() {
    set_opt(Opt::KeepAwake, u32::from(!active()));
    sync();
}

pub(crate) fn label() -> &'static str {
    t!("Не засыпать", "Keep awake", pt: "Manter acordado", es: "Mantener activo", de: "Wach halten", fr: "Garder éveillé")
}

pub(crate) fn short() -> &'static str {
    if active() {
        t!("Экран не гаснет", "Screen on", pt: "Tela ligada", es: "Pantalla activa", de: "Bildschirm an", fr: "Écran allumé")
    } else {
        t!("Не засыпать", "Awake", pt: "Acordado", es: "Activo", de: "Wach", fr: "Éveillé")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_maps_to_expected_execution_states() {
        assert_eq!(flags(false), ES_CONTINUOUS);
        assert_eq!(flags(true), ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
}
