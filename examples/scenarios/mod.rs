use slint_snapshot::SnapshotRuntime;

mod controls;
mod profiles;
mod review;
mod tools;
mod tray;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn tray_home_and_update_controls() -> TestResult {
    // Slint installs one platform. Each scenario gets its own window.
    let runtime = SnapshotRuntime::new()?;
    tray::selected_presets_stand_out_in_both_themes(&runtime)?;
    tray::home_controls_respect_device_and_state(&runtime)?;
    tray::recover_controls(&runtime)?;
    tools::browse_without_typing(&runtime)?;
    tools::tool_search_routes_without_writing(&runtime)?;
    tools::offline_search_and_recovery(&runtime)?;
    profiles::profile_and_rule_search(&runtime)?;
    controls::graphics_blockers(&runtime)?;
    controls::monitoring_follows_sensor_identity(&runtime)?;
    tools::share_controls_use_one_local_preview(&runtime)?;
    tools::update_controls_respect_proxy_edits_and_consent(&runtime)?;
    controls::controls_precede_details(&runtime)?;
    review::draft_errors_clear_as_inputs_change(&runtime)?;
    review::dismissals_keep_edits_by_default(&runtime)?;
    controls::threshold_editor_preserves_its_fields(&runtime)?;
    controls::rog_commands_explain_their_constraints(&runtime)?;
    controls::custom_colors_require_a_preview(&runtime)?;
    controls::precise_levels_require_a_preview(&runtime)?;
    review::review_and_diagnostics(&runtime)?;
    review::keyboard_review_and_undo(&runtime)?;
    review::recent_changes(&runtime)?;
    profiles::result_and_rule_controls(&runtime)?;
    profiles::profile_selection_survives_polling_and_review(&runtime)?;
    profiles::dual_battery_profiles_keep_their_slot_assignments(&runtime)?;
    tray::shortcut_focus_follows_the_control(&runtime)?;
    tray::customize_the_tray_without_touching_hardware(&runtime)?;
    tray::long_choices_wrap_and_active_settings_do_nothing(&runtime)?;
    tray::tray_preferences_and_compact_layout(&runtime)?;
    tools::language_controls_switch_in_place(&runtime)
}
