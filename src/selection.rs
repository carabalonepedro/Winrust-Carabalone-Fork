//! Default component selection for the installer window and `install all`.

pub(crate) const RUST_EXPLORER: &str = "rust-explorer";

pub(crate) fn selected_by_default(name: &str, installed: bool) -> bool {
    name != RUST_EXPLORER || installed
}

/// Resolve explicit names and "all" in installer table order, regardless of the argument order.
pub(crate) fn install_order<'a, I: Iterator<Item = usize>>(
    names: &[&'a str],
    defaults: impl Fn() -> I,
    find: impl Fn(&str) -> Option<usize>,
) -> Result<Vec<usize>, &'a str> {
    let mut indices = Vec::new();
    for &name in names {
        if name == "all" {
            indices.extend(defaults());
        } else {
            indices.push(find(name).ok_or(name)?);
        }
    }
    indices.sort_unstable();
    indices.dedup();
    Ok(indices)
}

/// The "Express" choice of the window: the recommended components (not the Explorer replacement, never the extras), and
/// everything already installed stays (express never removes anything).
pub(crate) fn express_pick(name: &str, bulk: bool, installed: bool) -> bool {
    installed || (bulk && selected_by_default(name, false))
}

/// Whether a first install may only go ahead with a restore point. The stand-alone tools add files and shortcuts; everything
/// else (also a component added later) changes Windows. An update changes no settings that are not already changed.
pub(crate) fn needs_restore_point(name: &str, installed: bool) -> bool {
    !installed && !matches!(name, "wiztree" | "photoview" | "rust-settings" | "rust-explorer-app" | "cine")
}

/// What the window's button does with the switches: (to remove, to install). A switch says "I want this installed", so
/// only the difference is touched. `rows` is in install order; removal runs backwards (rust-explorer before topbar).
pub(crate) fn plan(
    rows: &[usize],
    installed: impl Fn(usize) -> bool,
    wanted: impl Fn(usize) -> bool,
) -> (Vec<usize>, Vec<usize>) {
    let remove = rows.iter().rev().copied().filter(|&i| installed(i) && !wanted(i)).collect();
    let install = rows.iter().copied().filter(|&i| !installed(i) && wanted(i)).collect();
    (remove, install)
}

/// The window's job, (component, install?) in order. `renew`: the installed ones are updated even when there is something to
/// install or remove, so that no component of an older version stays next to the new ones; with no difference they always are.
pub(crate) fn steps(
    rows: &[usize],
    installed: impl Fn(usize) -> bool,
    wanted: impl Fn(usize) -> bool,
    renew: bool,
) -> Vec<(usize, bool)> {
    let (rm, add) = plan(rows, &installed, &wanted);
    let renew = renew || (rm.is_empty() && add.is_empty());
    let put = rows.iter().copied().filter(|&i| wanted(i) && (renew || !installed(i)));
    rm.iter().map(|&i| (i, false)).chain(put.map(|i| (i, true))).collect()
}

pub(crate) use winrust_common::modules::linked;

/// Safe Mode adds and updates the independent tools, nothing else. true: all of them are there already.
pub(crate) fn safe_plan<'a>(components: impl IntoIterator<Item = (usize, &'a str, bool)>) -> (Vec<usize>, bool) {
    let (mut all, mut update) = (Vec::new(), true);
    for (index, name, is_installed) in components {
        if matches!(name, "wiztree" | "photoview" | "rust-settings") {
            all.push(index);
            update &= is_installed;
        }
    }
    (all, update)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_order_expands_defaults_and_deduplicates_in_table_order() {
        let plugins = ["rust-search", "topbar", RUST_EXPLORER, "purge"];
        let defaults = || [0, 1].into_iter();
        let find = |name: &str| plugins.iter().position(|&plugin| plugin == name);
        assert_eq!(install_order(&[RUST_EXPLORER, "all", "topbar"], defaults, find), Ok(vec![0, 1, 2]));
        assert_eq!(install_order(&["purge", "unknown"], defaults, find), Err("unknown"));
    }

    #[test]
    fn plan_touches_only_the_difference() {
        // 0 installed+wanted, 1 installed+unwanted, 2 new+wanted, 3 new+unwanted, 4 installed+unwanted
        let inst = [true, true, false, false, true];
        let want = [true, false, true, false, false];
        let (rm, add) = plan(&[0, 1, 2, 3, 4], |i| inst[i], |i| want[i]);
        assert_eq!(rm, vec![4, 1]); // backwards
        assert_eq!(add, vec![2]);
    }

    #[test]
    fn the_job_takes_the_bar_away_last_and_leaves_nothing_old_behind() {
        // 0 topbar, 1 rust-explorer, 2 an extra, 3 not there
        let inst = |i| i < 3;
        assert_eq!(steps(&[0, 1, 2, 3], inst, |i| i == 2, false), [(1, false), (0, false)]);
        assert_eq!(steps(&[0, 1, 2, 3], inst, |i| i < 3, false), [(0, true), (1, true), (2, true)], "an update");
        assert_eq!(steps(&[0, 1, 2, 3], inst, |_| true, false), [(3, true)]);
        assert_eq!(steps(&[0, 1, 2, 3], inst, |_| true, true), [(0, true), (1, true), (2, true), (3, true)]);
    }

    #[test]
    fn explorer_and_topbar_go_together() {
        assert_eq!(linked(RUST_EXPLORER, true), Some(("topbar", true)));
        assert_eq!(linked("topbar", false), Some((RUST_EXPLORER, false)));
        assert_eq!(linked("topbar", true), None);
    }

    #[test]
    fn fresh_install_does_not_replace_explorer_by_default() {
        assert!(!selected_by_default(RUST_EXPLORER, false));
        assert!(selected_by_default("topbar", false));
        assert!(selected_by_default("rust-search", false));
    }

    #[test]
    fn express_installs_the_safe_set_and_keeps_what_is_there() {
        assert!(express_pick("topbar", true, false));
        assert!(!express_pick(RUST_EXPLORER, true, false), "Explorer is replaced only on request");
        assert!(express_pick(RUST_EXPLORER, true, true), "an installed one is not removed");
        assert!(["purge", "debloat", "cine"].iter().all(|n| !express_pick(n, false, false)), "extras never by default");
        assert!(express_pick("debloat", false, true));
    }

    #[test]
    fn only_system_changes_wait_for_a_restore_point() {
        for name in ["rust-search", "rtaskmgr-win32", "topbar", RUST_EXPLORER, "wintools", "debloat", "future-plugin"] {
            assert!(needs_restore_point(name, false), "{name}");
            assert!(!needs_restore_point(name, true), "{name}: an update");
        }
        assert!(!needs_restore_point("wiztree", false) && !needs_restore_point("photoview", false));
    }

    #[test]
    fn existing_rust_explorer_is_selected_for_gui_updates() {
        assert!(selected_by_default(RUST_EXPLORER, true));
    }

    #[test]
    fn safe_mode_only_adds_or_updates_the_independent_tools() {
        let names = [
            "rust-search",
            "rtaskmgr-win32",
            "topbar",
            RUST_EXPLORER,
            "wiztree",
            "photoview",
            "rust-settings",
            "debloat",
            "purge",
            "future-plugin",
        ];
        let plan = |installed: &[usize]| {
            safe_plan(names.into_iter().enumerate().map(|(i, name)| (i, name, installed.contains(&i))))
        };
        assert_eq!(plan(&[]), (vec![4, 5, 6], false));
        assert_eq!(plan(&[0, 1, 2, 3, 4, 7, 8]), (vec![4, 5, 6], false));
        assert_eq!(plan(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]), (vec![4, 5, 6], true));
    }
}
