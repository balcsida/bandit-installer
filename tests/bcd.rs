//! BCD tests on a real phone BCD: plan, writer, independent check, bcdedit commands.
//!
//! ```text
//!     LUMIA_TEST_BCD=<EFI/Microsoft/Boot/BCD of a phone backup> cargo test --test bcd
//! ```
//!
//! No BCD is shipped (it comes from a phone): without the variable these tests do nothing.
//! The same checks run on a made-up hive in the unit tests of src/bcd.rs.

use bandit_installer::bcd::{self, BcdView, Options, Plan};
use bandit_installer::regfw;

fn phone_bcd() -> Option<Vec<u8>> {
    let path = std::env::var_os("LUMIA_TEST_BCD").filter(|p| std::path::Path::new(p).is_file());
    if path.is_none() {
        eprintln!("skipped: set LUMIA_TEST_BCD to a phone's BCD");
    }
    path.map(|p| std::fs::read(p).unwrap())
}

fn options() -> [(&'static str, Options); 4] {
    [
        ("android-only", Options { android_only: true, ..Options::default() }),
        ("android-default-voldown-windows", Options { voldown: true, ..Options::default() }),
        ("windows-default-voldown-android", Options { default_android: false, voldown: true, timeout: 5, android_only: false }),
        ("android-default-no-key", Options::default()),
    ]
}

fn file_name(path: &str) -> String {
    path.to_lowercase().rsplit('\\').next().unwrap_or("").to_string()
}

#[test]
fn reads_phone_bcd() {
    let Some(data) = phone_bcd() else { return };
    let view = BcdView::from_bytes(data).unwrap();
    assert!(!view.flash_actions().is_empty(), "volume up must open flash mode");
    assert!(view.template().is_some());
    let windows = view.windows();
    assert!(windows.is_some());
    // Windows is the entry that was the default
    let default = view.default();
    if ["winload.efi", "mobilestartup.efi"].contains(&file_name(&view.path(&default)).as_str()) {
        assert_eq!(windows, Some(default));
    }
}

#[test]
fn plans() {
    let Some(data) = phone_bcd() else { return };
    let view = BcdView::from_bytes(data).unwrap();
    for (name, opts) in options() {
        let plan = Plan::new(&view, &opts).unwrap();
        let android = if opts.default_android { plan.order.first() } else { plan.order.last() };
        assert_eq!(android.map(String::as_str), Some(bcd::ANDROID), "{name}");
        for (_key, element, _targets) in &plan.flash {
            assert!(!plan.targets.iter().any(|t| t.0 == *element), "{name}: the flash mode target must not change");
        }
    }
}

#[test]
fn the_writer_verifies() {
    let Some(data) = phone_bcd() else { return };
    let view = BcdView::from_bytes(data.clone()).unwrap();
    for (name, opts) in options() {
        let plan = Plan::new(&view, &opts).unwrap();
        let out = bcd::write_hive(data.clone(), &plan, None).unwrap();
        assert_eq!(regfw::check_bytes(&out), Vec::<String>::new(), "{name}");
        let after = BcdView::from_bytes(out.clone()).unwrap();
        let (guid, errors) = bcd::verify(&view, &after, &plan);
        assert_eq!(errors, Vec::<String>::new(), "{name}");
        assert_eq!(guid.as_deref(), Some(bcd::ANDROID_FIXED), "{name}");
        assert_eq!(after.flash_actions(), view.flash_actions(), "{name}");
        // a second run replaces the entry instead of adding another one
        let again = bcd::write_hive(out, &Plan::new(&after, &opts).unwrap(), None).unwrap();
        assert_eq!(regfw::check_bytes(&again), Vec::<String>::new(), "{name}");
        assert_eq!(BcdView::from_bytes(again).unwrap().bootshim_entries().len(), 1, "{name}");
    }
}

#[test]
fn android_only_voldown_starts_android() {
    let Some(data) = phone_bcd() else { return };
    let view = BcdView::from_bytes(data.clone()).unwrap();
    let plan = Plan::new(&view, &options()[0].1).unwrap();
    let after = BcdView::from_bytes(bcd::write_hive(data, &plan, None).unwrap()).unwrap();
    let voldown: Vec<String> =
        after.actions().into_iter().filter(|a| a.0 == bcd::KEY_VOLDOWN).flat_map(|a| a.2).map(|g| after.path(&g).to_lowercase()).collect();
    assert_eq!(voldown, [bcd::BOOTSHIM_PATH.to_lowercase()]);
    assert_eq!(after.flash_actions(), view.flash_actions());
}

/// A boot list naming a missing entry (bcdedit refuses it) is planned and written.
#[test]
fn orphan_in_boot_list() {
    let Some(data) = phone_bcd() else { return };
    let orphan = "{0badf00d-0000-4000-8000-000000000001}";
    let mut order = BcdView::from_bytes(data.clone()).unwrap().order();
    order.push(orphan.to_string());
    let mut h = regfw::Hive::new(data).unwrap();
    let objects = h.node_get_child(h.root(), "Objects").unwrap().unwrap();
    let mgr = h.node_get_child(objects, bcd::BOOTMGR).unwrap().unwrap();
    let els = h.node_get_child(mgr, "Elements").unwrap().unwrap();
    let el = match h.node_get_child(els, bcd::E_ORDER).unwrap() {
        Some(el) => el,
        None => h.node_add_child(els, bcd::E_ORDER).unwrap(),
    };
    h.node_set_value(el, "Element", bcd::REG_MULTI_SZ, &bcd::multi_sz(&order)).unwrap();
    let src = h.finish().to_vec();
    let view = BcdView::from_bytes(src.clone()).unwrap();
    assert!(view.order().iter().any(|g| g == orphan));
    for (name, opts) in options() {
        let plan = Plan::new(&view, &opts).unwrap();
        assert_eq!(plan.orphans, [orphan], "{name}");
        assert!(!plan.order.iter().any(|g| g == orphan), "{name}");
        let out = bcd::write_hive(src.clone(), &plan, None).unwrap();
        assert_eq!(regfw::check_bytes(&out), Vec::<String>::new(), "{name}");
        let after = BcdView::from_bytes(out).unwrap();
        assert_eq!(bcd::verify(&view, &after, &plan).1, Vec::<String>::new(), "{name}");
        assert!(!after.order().iter().any(|g| g == orphan), "{name}");
    }
}

#[test]
fn bcdedit_commands() {
    let Some(data) = phone_bcd() else { return };
    let view = BcdView::from_bytes(data).unwrap();
    let plan = Plan::new(&view, &options()[1].1).unwrap();
    let g = "{11111111-2222-3333-4444-555555555555}";
    let cmds = bcd::bcdedit_commands(&plan, g);
    let flat: Vec<String> = cmds.iter().map(|c| c.join(" ")).collect();
    assert!(flat.contains(&format!("/set {g} path {}", bcd::BOOTSHIM_PATH)), "{flat:?}");
    assert!(flat.contains(&format!("/default {g}")), "{flat:?}");
    assert!(cmds.iter().any(|c| c.len() > 3 && c[..3] == ["/set", "{bootmgr}", "customactions"]));
    for (_key, element, _targets) in &plan.flash {
        let never = format!("/set {{bootmgr}} custom:{element:08x}");
        assert!(!flat.iter().any(|x| x.starts_with(&never)), "the flash mode target is never rewritten");
    }
}
