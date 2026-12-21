use super::*;

#[test]
fn confirm_prompts_cover_dangerous_actions() {
    assert!(ConfirmAction::Rollback("plugin-a".into())
        .prompt()
        .contains("plugin-a"));
    assert!(ConfirmAction::Restore(7).prompt().contains("#7"));
    assert_eq!(ConfirmAction::Unload("x".into()).method(), "plugin.unload");
    assert_eq!(
        ConfirmAction::Disable("x".into()).payload()["plugin_id"],
        "x"
    );
    let admit = ConfirmAction::Admit {
        plugin_id: "plugin-a".into(),
        mount: "/system/a".into(),
    };
    assert!(admit.prompt().contains("/system/a"));
    assert_eq!(admit.method(), "plugin.admit");
    assert_eq!(admit.payload()["mount"], "/system/a");
}

#[test]
fn app_starts_without_selection_or_overlay() {
    let app = App::new(Path::new("/tmp/clevis.sock"));
    assert_eq!(app.selected, "/");
    assert!(app.overlay.is_none());
    assert!(!app.command_open);
    assert!(app.selected_plugin_id().is_none());
}
