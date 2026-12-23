# Clearance list

Status: approved by the owner on 2026-12-22 (list SHA-256 before this record: `43acf1436112c1981f8546e4de8e85ed3c74b22b428fd3bc8d5f2fbdd405c15c`). The approval covers the file labels, the check parity map, the test inventory and the supplement.

Owner decisions at approval: the clearance base is `2d2e41de711dc57d53c08575af3ea5e401023fcd` in place of the `08f743b` that the plan names; gaps A to D are kept.

The sections up to "Supplement" list revision `08f743b90956a36f7e5f842c1ecae262f2896073` (S0 task 1). The supplement lists what `2d2e41d` adds.

## File labels at the base

| path | label |
|---|---|
| `.cargo/config.toml` | rewrite |
| `.githooks/pre-commit` | keep |
| `.github/workflows/check.yml` | rewrite |
| `.gitignore` | keep |
| `AGENTS.md` | keep |
| `CONSTRAINTS.md` | rewrite |
| `CONTRIBUTE.md` | keep |
| `Cargo.lock` | rewrite |
| `Cargo.toml` | rewrite |
| `LICENSE` | keep |
| `README.md` | rewrite |
| `REVIEW.md` | keep |
| `SPEC.md` | rewrite |
| `adapters/rustc-1-100/Cargo.toml` | delete |
| `adapters/rustc-1-100/build.rs` | delete |
| `adapters/rustc-1-100/src/cargo_layout.rs` | delete |
| `adapters/rustc-1-100/src/cargo_layout/checksum.rs` | delete |
| `adapters/rustc-1-100/src/cargo_layout/config.rs` | delete |
| `adapters/rustc-1-100/src/cargo_layout/extraction.rs` | delete |
| `adapters/rustc-1-100/src/cargo_layout/sources.rs` | delete |
| `adapters/rustc-1-100/src/compile.rs` | delete |
| `adapters/rustc-1-100/src/fragment.rs` | delete |
| `adapters/rustc-1-100/src/lib.rs` | delete |
| `adapters/rustc-1-100/src/main.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/bounds.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/cfg.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/inlining.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/inlining/integrate.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/locals.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/queries.rs` | delete |
| `adapters/rustc-1-100/src/mir_passes/tests.rs` | delete |
| `adapters/rustc-1-100/src/options.rs` | delete |
| `adapters/rustc-1-100/src/outputs.rs` | delete |
| `adapters/rustc-1-100/src/outputs/elf.rs` | delete |
| `adapters/rustc-1-100/src/overlay.rs` | delete |
| `adapters/rustc-1-100/src/overlay/semantic.rs` | delete |
| `adapters/rustc-1-100/src/overlay/semantic/index.rs` | delete |
| `adapters/rustc-1-100/src/overlay/semantic/index/scopes.rs` | delete |
| `adapters/rustc-1-100/src/overlay/semantic/queries.rs` | delete |
| `adapters/rustc-1-100/src/overlay/semantic/tests.rs` | delete |
| `adapters/rustc-1-100/src/overlay/syntax.rs` | delete |
| `adapters/rustc-1-100/src/overlay/syntax/tests.rs` | delete |
| `adapters/rustc-1-100/src/overlay/tests.rs` | delete |
| `adapters/rustc-1-100/src/svh.rs` | delete |
| `adapters/rustc-1-100/src/svh/archive.rs` | delete |
| `adapters/rustc-1-100/test_binary.py` | delete |
| `clippy.toml` | rewrite |
| `engine/Cargo.toml` | delete |
| `models/generation_publication.cfg` | delete |
| `models/generation_publication.tla` | delete |
| `models/ordered_validation.cfg` | delete |
| `models/ordered_validation.tla` | delete |
| `rust-toolchain.toml` | rewrite |
| `rustfmt.toml` | keep |
| `scripts/check` | rewrite |
| `src/adapter.rs` | delete |
| `src/bin/crabinary.rs` | delete |
| `src/cache/manifest.rs` | delete |
| `src/cache/mod.rs` | delete |
| `src/cache/policy.rs` | delete |
| `src/cache/read_log.rs` | delete |
| `src/cache/store.rs` | delete |
| `src/cache/store/attacks.rs` | delete |
| `src/cache/store/attacks/admission.rs` | delete |
| `src/cache/store/conflict.rs` | delete |
| `src/cache/store/files.rs` | delete |
| `src/cache/store/gc.rs` | delete |
| `src/cache/store/publication.rs` | delete |
| `src/cache/store/tests.rs` | delete |
| `src/codegen_policy/client.rs` | delete |
| `src/codegen_policy/mod.rs` | delete |
| `src/codegen_policy/worker_tests.rs` | delete |
| `src/codegen_policy/worker_tests/archive.rs` | delete |
| `src/codegen_policy/worker_tests/link_set.rs` | delete |
| `src/codegen_policy/worker_tests/renew.rs` | delete |
| `src/codegen_policy/worker_tests/staticlib.rs` | delete |
| `src/engine.rs` | delete |
| `src/error.rs` | delete |
| `src/execution/mod.rs` | delete |
| `src/lib.rs` | delete |
| `src/lsp/mod.rs` | delete |
| `src/measurement/edits.rs` | delete |
| `src/measurement/mod.rs` | delete |
| `src/measurement/resources.rs` | delete |
| `src/measurement/stats.rs` | delete |
| `src/measurement/workloads.rs` | delete |
| `src/plan/build_script.rs` | delete |
| `src/plan/lock.rs` | delete |
| `src/plan/manifest.rs` | delete |
| `src/plan/manifest/features.rs` | delete |
| `src/plan/manifest/flags.rs` | delete |
| `src/plan/manifest/graph.rs` | delete |
| `src/plan/manifest/lints.rs` | delete |
| `src/plan/manifest/packages.rs` | delete |
| `src/plan/manifest/packages/tests.rs` | delete |
| `src/plan/manifest/profiles.rs` | delete |
| `src/plan/manifest/profiles/tests.rs` | delete |
| `src/plan/manifest/targets.rs` | delete |
| `src/plan/manifest/targets/tests.rs` | delete |
| `src/plan/manifest/tests.rs` | delete |
| `src/plan/manifest/versions.rs` | delete |
| `src/plan/mod.rs` | delete |
| `src/plan/settings.rs` | delete |
| `src/plan/toml.rs` | delete |
| `src/plan/toml/strings.rs` | delete |
| `src/plan/toml/tests.rs` | delete |
| `src/syntax/mod.rs` | delete |
| `src/wire.rs` | delete |
| `tests/checked_execution.rs` | delete |
| `tests/edit_cost.rs` | delete |
| `tests/overlay_isolation.rs` | delete |
| `tests/private_edit.rs` | delete |
| `tests/warm_completion.rs` | delete |

## Check parity map at the base

| file | lines | present check | mapping |
|---|---|---|---|
| `scripts/check` | 19-22 | `RUSTC_BOOTSTRAP` in `.cargo/config.toml` is never `1`; the file must exist | S0 row manifests |
| `scripts/check` | 24 | `cargo fmt --check` over all members | S0 row format |
| `scripts/check` | 25 | `cargo clippy`, all targets and features, warnings denied | S0 row lint |
| `scripts/check` | 26-27 | Workspace unit and doc tests | S0 row test |
| `scripts/check` | 28 | Tests of the package `crabinary-rustc-1-100` | removed at S0 and returned at S1 by row adapter |
| `scripts/check` | 29 | Integration test build of `crabinary` | S0 row test |
| `scripts/check` | 31-52 | `sloplint` on `PATH`, zero findings, zero skipped files | S0 row sloplint |
| `scripts/check` | 54-55, 1178-1203 | Build and process control of the adapter parser `test_binary.py` | removed, replaced by D42 |
| `scripts/check` | 126, 138 | No non-doc comments | S0 row floor |
| `scripts/check` | 250-251 | No `todo!` or `unimplemented!` | S0 row floor |
| `scripts/check` | 252-262 | No `allow` or `expect` lint suppression | S0 row floor |
| `scripts/check` | 790-792 | `serde` and `sonic_rs` only in `src/lsp/` | S0 row manifests |
| `scripts/check` | 801-804 | No path into a private submodule | S0 row floor |
| `scripts/check` | 834-1149 | Self-tests of the module boundary scan | removed, replaced by D42 |
| `scripts/check` | 1206-1222 | TLC over `models/*.tla`; `tlc` on `PATH` | removed at S0 and returned at S1 by row models |
| `.github/workflows/check.yml` | 24-30 | `sloplint` 0.2.0 download with SHA-256 check | S0 row sloplint |
| `.github/workflows/check.yml` | 31-40 | TLA+ tools jar with SHA-256 check (1.8.0 from S1, D37) | removed at S0 and returned at S1 by row models |
| `.github/workflows/check.yml` | 46 | `cargo fetch --locked` rejects a stale lockfile | S0 row gate-build |

## Kept gaps

The plan has no case for these behaviours. The owner kept them: each stage below writes the named tests.

| gap | behaviour | stage | tests |
|---|---|---|--:|
| A | A nested `crab` run under one job slot (`-j1`) does not deadlock. | S2 | 12 |
| B | `crab run` and `crab test` keep the selected executable and its sibling files when a rebuild replaces the public path. | S2 | 8 |
| C | Editor references and rename refuse stale results; failure isolation groups and expires by the files that were read. | S4 | 8 |
| D | Untrusted store directory, relink after an external `-Clink-arg` object changes, `LD_PRELOAD` in the compiler environment, bounded test output evidence. | S1, S2 | 7 |

## Test inventory at the base

Revision `08f743b` holds no doc test.

### `adapters/rustc-1-100/src/cargo_layout.rs`

| line | test | disposition |
|--:|---|---|
| 466 | `probe_rejects_empty_and_non_directory_roots` | returned at S2 by S2 task 7 |
| 520 | `pinned_empty_workspace_allows_inventory_but_not_complete_layout` | returned at S2 by S2 task 7 |
| 536 | `discovery_never_generates_a_missing_lock_for_a_valid_project` | returned at S4 by acceptance case "Incomplete references" |
| 600 | `pinned_intact_archive_reuses_the_marked_source_in_place` | returned at S2 by S2 task 7 |
| 619 | `resolve_symlinked_tmpdir_preserves_warm_registry_files` | returned at S2 by S2 task 7 |
| 670 | `pinned_marked_archive_rejects_an_added_build_script_without_removing_it` | returned at S2 by S2 task 7 |
| 680 | `pinned_marked_archive_rejects_same_size_source_edits_without_repair` | returned at S2 by S2 task 7 |
| 691 | `pinned_marked_archive_requires_each_file_with_its_original_kind` | returned at S2 by S2 task 7 |
| 704 | `pinned_marked_archive_rejects_hidden_nested_links_and_empty_directories` | returned at S2 by S2 task 7 |
| 719 | `contract_non_utf8_physical_home_is_rejected_before_extraction_or_layout` | returned at S2 by S2 task 7 |
| 746 | `contract_missing_home_below_a_logical_parent_is_not_a_bad_registry_entry` | returned at S2 by S2 task 7 |
| 773 | `contract_warm_registry_never_follows_links_even_with_a_matching_archive` | returned at S2 by S2 task 7 |
| 813 | `contract_cold_registry_rejects_linked_inputs_instead_of_replacing_or_fetching_them` | returned at S2 by S2 task 7 |
| 856 | `source_membership_symlinked_cargo_home_extracts_and_reuses_a_locked_crate_offline` | returned at S2 by S2 task 7 |
| 881 | `symlinked_cargo_home_uses_logical_config_base_and_canonical_registry` | returned at S2 by S2 task 7 |
| 961 | `source_membership_mixed_lock_preserves_local_packages_and_blocks_fetch` | returned at S2 by acceptance case "Refusal before any effect" |
| 1023 | `source_membership_unpacked_registry_rejects_an_unlisted_library` | returned at S2 by S2 task 7 |
| 1072 | `source_membership_interrupted_extraction_discards_a_stale_build_script` | returned at S2 by S2 task 7 |
| 1100 | `local_sources_pinned_git_cannot_be_verified_by_fetching_a_registry` | returned at S2 by acceptance case "Refusal before any effect" |
| 1123 | `local_sources_missing_directory_replacement_cannot_fall_back_to_the_cache` | returned at S2 by acceptance case "Refusal before any effect" |
| 1138 | `local_sources_unpacked_registry_needs_file_checksums_without_an_archive` | returned at S2 by S2 task 7 |
| 1181 | `interrupted_marker_is_replaced_before_two_probes_publish_the_same_package` | returned at S2 by S2 task 7 |
| 1215 | `probe_discovers_configs_target_vendor_and_extracts_cached_crate` | returned at S2 by S2 task 7 |
| 1301 | `repair_directory_source_accepts_pinned_cargo_vendor_metadata_and_checks_the_lock` | returned at S2 by S2 task 7 |
| 1378 | `renewal_lock_discovery_authenticates_the_same_archive_for_all_cargo_versions` | returned at S2 by S2 task 8 |
| 1410 | `renewal_source_replacements_merge_by_key_and_use_the_defining_config_directory` | returned at S2 by S2 task 7 |
| 1442 | `repair_alternative_registry_paths_on_one_host_follow_cargo_index_identity` | returned at S2 by S2 task 7 |
| 1486 | `repair_registry_archive_requires_its_locked_sha256_even_after_extraction` | returned at S2 by S2 task 7 |
| 1505 | `parse_lock_and_config_helpers_handle_quoted_and_inline_values` | returned at S2 by S2 task 7 |
| 1551 | `complete_discovery_rejects_zero_package_lock_for_a_standalone_package` | returned at S2 by acceptance case "Stale test agreement" |
| 1588 | `complete_discovery_rejects_zero_package_lock_at_a_virtual_workspace_member` | returned at S2 by acceptance case "Stale test agreement" |

### `adapters/rustc-1-100/src/compile.rs`

| line | test | disposition |
|--:|---|---|
| 766 | `compiler_environment_cannot_inject_a_hash_or_process_controls` | returned at S1 by test `compiler_environment_cannot_inject_a_hash_or_process_controls` |
| 784 | `public_dispatch_compiles_env_inputs_in_the_adapter_not_the_caller` | returned at S2 by acceptance case "Macro reads a variable" |
| 914 | `repack_svh_preserves_downstream_rlib_linking_across_private_body_edit` | returned at S9 by acceptance case "A body edit stops at the unit edge" |
| 1022 | `generic_edit_must_change_svh_and_invalidate_exported_mir` | returned at S2 by acceptance case "Invariant matrix" |

### `adapters/rustc-1-100/src/lib.rs`

| line | test | disposition |
|--:|---|---|
| 326 | `sysroot_is_embedded_and_driver_links` | returned at S1 by acceptance case "Role identity" |
| 336 | `ping_and_shutdown_round_trip` | removed, replaced by D8 |
| 346 | `worker_mode_rejects_disallowed_requests_in_ipc_loop` | removed, replaced by D12 |

### `adapters/rustc-1-100/src/mir_passes/tests.rs`

| line | test | disposition |
|--:|---|---|
| 18 | `session_pins_enforce_opt_level_less_and_mir_opt_level_one` | removed, replaced by D2 |
| 43 | `active_policy_and_cycle_stack_guards_restore_state` | removed, replaced by D2 |
| 67 | `i08_borrowck_error_fails_before_mir_passes` | returned at S2 by acceptance case "Invariant matrix" |
| 150 | `passes_a_through_e_mutual_recursion_and_debug_guard_probe_compile_and_run` | returned at S1 by acceptance case "`execution_differential`" |
| 249 | `mir_opt_level_two_passes_are_absent_under_dev_policy_pin` | removed, replaced by D2 |

### `adapters/rustc-1-100/src/outputs.rs`

| line | test | disposition |
|--:|---|---|
| 731 | `capture_skips_only_the_replaced_companion` | returned at S2 by S2 task 41 |
| 751 | `fresh_cgu_notes_are_not_mandatory_outputs` | returned at S2 by S2 task 41 |

### `adapters/rustc-1-100/src/overlay.rs`

| line | test | disposition |
|--:|---|---|
| 914 | `pinned_workspace_binding_rejects_aliases_of_closed_documents` | removed, replaced by D12 |

### `adapters/rustc-1-100/src/overlay/semantic/tests.rs`

| line | test | disposition |
|--:|---|---|
| 68 | `contract_navigation_requires_a_unique_macro_argument_meaning` | removed, replaced by D12 |
| 97 | `contract_tokens_omit_conflicts_but_coalesce_identical_substitutions` | removed, replaced by D12 |
| 119 | `contract_shared_macro_site_blocks_references_and_rename_from_either_end` | returned at S4 by S4 task 4 |
| 151 | `boundary_field_and_path_substitutions_cannot_share_a_source_answer` | returned at S4 by S4 task 4 |
| 257 | `emission_shorthand_and_independent_uses_cannot_share_a_source_answer` | returned at S4 by S4 task 4 |
| 349 | `pinned_completion_prefers_visible_block_items_to_closure_captures` | returned at S7 by acceptance case "Completion members" |
| 410 | `pinned_completion_uses_the_resolved_path_spelling_for_reexports` | returned at S7 by acceptance case "Completion members" |
| 435 | `resolve_completion_block_imports_shadow_captures_only_in_their_value_scope` | returned at S7 by acceptance case "Completion members" |
| 482 | `resolve_completion_raw_qualified_segments_keep_the_resolved_alias_and_exclude_locals` | returned at S7 by acceptance case "Completion members" |
| 499 | `third_block_globs_offer_only_accessible_unambiguous_values_before_captures` | returned at S7 by acceptance case "Completion members" |
| 562 | `third_completion_prefers_local_tuple_and_unit_constructors_to_glob_functions` | returned at S7 by acceptance case "Completion members" |
| 600 | `third_completion_raw_constructor_shadows_glob_function_before_its_first_use` | returned at S7 by acceptance case "Completion members" |
| 632 | `third_completion_macro_generated_block_item_masks_only_the_shadowed_glob` | returned at S7 by acceptance case "Completion members" |
| 667 | `third_completion_masks_ambiguous_glob_reexports_unless_explicitly_shadowed` | returned at S7 by acceptance case "Completion members" |
| 694 | `third_completion_expanded_module_children_still_conflict_with_globs` | returned at S7 by acceptance case "Completion members" |
| 706 | `third_completion_block_foreign_items_mask_glob_values` | returned at S7 by acceptance case "Completion members" |
| 724 | `third_completion_offers_glob_variant_constructors_before_their_first_use` | returned at S4 by S4 task 8 |
| 741 | `third_qualified_raw_completion_keeps_original_bytes_across_combining_marks` | returned at S7 by acceptance case "Completion members" |
| 762 | `boundary_closure_completion_follows_visible_bindings_only_until_an_item` | returned at S7 by acceptance case "Completion members" |
| 809 | `contract_completion_tracks_conditional_bindings_from_guard_through_body_only` | returned at S7 by acceptance case "Completion members" |

### `adapters/rustc-1-100/src/overlay/syntax/tests.rs`

| line | test | disposition |
|--:|---|---|
| 58 | `pinned_selection_uses_right_sibling_and_preserves_document_edges` | returned at S5 by acceptance case "Editor symbols" |
| 83 | `pinned_selection_keeps_enclosing_function_at_adjacent_statements` | returned at S5 by acceptance case "Editor symbols" |

### `adapters/rustc-1-100/src/overlay/tests.rs`

| line | test | disposition |
|--:|---|---|
| 49 | `syntax_worker_handles_symbols_folds_selections_and_incomplete_recovery` | returned at S5 by acceptance case "Editor symbols" |
| 173 | `third_warm_include_bytes_follows_changes_and_restoration_beyond_link_parent` | returned at S2 by S2 task 14 |
| 190 | `third_warm_include_bytes_rechecks_link_target_despite_unrelated_overlay` | returned at S2 by S2 task 14 |
| 223 | `third_warm_include_bytes_uses_the_exact_open_spelling_beyond_link_parent` | removed, replaced by D12 |
| 246 | `third_warm_include_bytes_keeps_the_open_entry_when_its_leaf_link_dangles` | removed, replaced by D12 |
| 296 | `third_warm_include_bytes_reports_incomplete_when_open_spellings_diverge` | removed, replaced by D12 |
| 337 | `third_diagnostics_read_the_open_spelling_of_explicit_and_inferred_crate_roots` | removed, replaced by D12 |
| 382 | `third_same_revision_inspect_refuses_divergent_include_bytes_spellings` | removed, replaced by D12 |
| 434 | `third_warm_module_lookup_observes_second_candidate_beyond_link_parent` | returned at S2 by S2 task 14 |
| 453 | `third_warm_external_include_rechecks_text_beyond_link_parent` | returned at S2 by S2 task 14 |
| 529 | `pinned_unbound_close_rejects_both_alias_directions_without_losing_text` | removed, replaced by D12 |
| 562 | `resolve_relative_alias_close_requires_binding_in_both_directions` | removed, replaced by D12 |
| 595 | `resolve_unbound_close_keeps_distinct_parent_keys` | removed, replaced by D12 |
| 618 | `pinned_closed_generation_cannot_reenter_through_sync_or_inspect_alias` | returned at S4 by S4 task 2 |
| 650 | `pinned_bound_alias_close_restores_disk_without_closing_another_session` | removed, replaced by D12 |
| 687 | `pinned_relative_overlays_cannot_follow_an_inspect_to_a_different_workspace` | removed, replaced by D12 |
| 717 | `pinned_unbound_close_never_selects_one_of_two_workspace_suffixes` | removed, replaced by D12 |
| 744 | `pinned_bound_alias_limit_supersedes_text_until_either_spelling_closes` | returned at S4 by acceptance case "Editor work limits" |
| 903 | `contract_inspect_limit_invalidates_warm_dependents_until_newer_text` | returned at S4 by acceptance case "Editor work limits" |
| 914 | `contract_sync_limit_blocks_dependent_analysis_before_inspection` | returned at S4 by acceptance case "Editor work limits" |
| 927 | `contract_over_limit_identity_is_validated_before_superseding_open_text` | returned at S4 by acceptance case "UTF-16 edit transaction" |
| 1054 | `contract_sync_byte_limit_blocks_disk_until_close_and_requires_fresh_generation` | returned at S4 by acceptance case "Editor work limits" |
| 1061 | `contract_inspect_byte_limit_blocks_disk_until_close_and_requires_fresh_generation` | returned at S4 by acceptance case "Editor work limits" |
| 1102 | `semantic_worker_navigation_and_completion_queries_work_across_overlays` | returned at S4 by acceptance case "Proxy transparency" |
| 1188 | `semantic_worker_symbols_signature_tokens_and_inlay_hints_work_across_overlays` | returned at S4 by acceptance case "Proxy transparency" |
| 1279 | `resolved_tokens_distinguish_a_function_from_its_shadowing_local_across_edits` | returned at S4 by S4 task 8 |
| 1322 | `semantic_worker_close_overlay_and_untrusted_macros_mark_incomplete` | returned at S4 by S4 task 2 |

### `adapters/rustc-1-100/src/svh.rs`

| line | test | disposition |
|--:|---|---|
| 777 | `raw_rmeta_svh_round_trip_and_invalid_input_rejection` | removed, replaced by D11 |
| 835 | `i09_rejects_changed_trait_bounds_const_functions_and_opaque_layout_dependencies` | returned at S2 by acceptance case "Invariant matrix" |
| 867 | `i09_negative_control_arc_to_rc_changes_auto_traits_and_private_body_preserves_i09` | returned at S9 by acceptance case "A body edit stops at the unit edge" |

### `src/adapter.rs`

| line | test | disposition |
|--:|---|---|
| 3741 | `snapshot_hash_hex_round_trip_and_rejection` | returned at S0 by acceptance case "Digest is standard" |
| 3760 | `pass_mask_rejects_unknown_bits_and_trust_defaults_untrusted` | removed, replaced by D2 |
| 3775 | `sealed_read_log_stops_at_first_changed_entry_without_reading_tail` | returned at S2 by acceptance case "Invariant matrix" |
| 3829 | `adapter_request_and_response_round_trip` | removed, replaced by D51 |
| 3921 | `explanation_record_round_trip_and_unknown_cause` | returned at S2 by acceptance case "Causal explanation" |
| 3963 | `work_explanation_decode_rejects_non_canonical_and_overflow_duration` | removed, replaced by D51 |
| 4004 | `section_2_0_overlay_queries_round_trip_and_reject_bad_tags` | removed, replaced by D12 |
| 4077 | `section_2_0_sync_and_close_overlay_round_trip` | removed, replaced by D12 |
| 4127 | `overlay_structural_payloads_round_trip_and_reject_corrupt_frames` | removed, replaced by D12 |
| 4215 | `overlay_completion_rename_workspace_payloads_round_trip` | removed, replaced by D12 |
| 4278 | `overlay_signature_tokens_and_inlay_payloads_round_trip` | removed, replaced by D12 |
| 4338 | `external_worker_ipc_round_trips_and_rejects_bad_tags` | removed, replaced by D51 |

### `src/cache/manifest.rs`

| line | test | disposition |
|--:|---|---|
| 745 | `logical_path_remapping_and_k1_cross_checkout_invariance` | removed, replaced by D11 |
| 832 | `manifest_binary_round_trip_and_classified_failures` | returned at S2 by acceptance case "Corrupted record" |
| 909 | `generated_file_symlinks_cannot_silently_disappear_from_tree_identity` | returned at S2 by S2 task 14 |
| 919 | `literal_and_path_like_environment_values_cannot_alias` | returned at S2 by S2 task 14 |
| 951 | `hash_dir_tree_determinism_and_error_cases` | returned at S2 by acceptance case "Declared input change" |

### `src/cache/policy.rs`

| line | test | disposition |
|--:|---|---|
| 553 | `finite_samples_remain_decodable_when_their_sum_overflows` | removed, replaced by D11 |
| 583 | `finite_priorities_do_not_overflow_before_dividing_by_bytes` | removed, replaced by D11 |
| 611 | `policy_173_math_zero_boundary_and_threshold_fallback` | removed, replaced by D11 |
| 688 | `policy_174_second_request_and_binary_ledger_round_trip` | removed, replaced by D11 |
| 729 | `policy_tags_read_outcome_and_atomic_file_persistence` | removed, replaced by D11 |

### `src/cache/read_log.rs`

| line | test | disposition |
|--:|---|---|
| 123 | `exhaustive_fsm_matches_ordered_validation_tla_invariant` | returned at S2 by acceptance case "Invariant matrix" |
| 209 | `negative_lookup_detects_new_appearance_and_rejects_positive_kind` | returned at S2 by S2 task 14 |
| 244 | `unordered_barrier_stops_at_barrier_with_none_observation` | returned at S2 by S2 task 14 |

### `src/cache/store/attacks.rs`

| line | test | disposition |
|--:|---|---|
| 100 | `existing_non_private_directories_are_not_trusted_or_chmodded` | returned at S2 by test `existing_non_private_directories_are_not_trusted_or_chmodded` |
| 112 | `commit_rejects_missing_duplicate_unbound_or_escaping_outputs` | returned at S2 by S2 task 41 |
| 175 | `checksum_valid_identity_substitutions_cannot_hit` | returned at S2 by S2 task 41 |
| 218 | `changed_staged_bytes_cannot_be_promoted_under_the_original_digest` | returned at S2 by S2 task 41 |
| 241 | `disk_recheck_runs_while_the_generation_is_exclusively_locked` | returned at S2 by acceptance case "Mandatory bundle" |
| 261 | `recheck_io_failure_is_not_an_optional_store_write_failure` | returned at S2 by S2 task 41 |
| 276 | `unavailable_mandatory_blobs_fail_publication_even_when_target_outputs_exist` | returned at S2 by acceptance case "Mandatory bundle" |
| 324 | `quarantine_io_is_not_an_optional_cache_write` | returned at S2 by S2 task 41 |
| 352 | `prior_valid_destination_is_never_unlinked_when_replacing_from_itself` | returned at S2 by acceptance case "Interrupted target installation" |
| 364 | `corruption_can_be_rebuilt_in_place_without_manual_cache_cleanup` | returned at S2 by acceptance case "Corrupted record" |
| 385 | `direct_republication_quarantines_invalid_manifests_without_poisoning_gc` | returned at S2 by acceptance case "Corrupted record" |
| 423 | `direct_repair_waits_for_the_last_reader_and_requires_successful_quarantine` | returned at S2 by acceptance case "Corrupted record" |
| 477 | `untraceable_lease_pins_unleased_predecessor_and_optional_artifacts_until_repair` | removed, replaced by D11 |
| 565 | `a_missing_pending_side_cannot_orphan_a_retired_reader` | returned at S2 by acceptance case "Two writers" |
| 612 | `an_interrupted_incoming_record_is_not_a_committed_conflict` | returned at S2 by acceptance case "Kill during publication" |
| 669 | `a_sealed_parent_cannot_authorize_a_staged_child_before_recovery` | removed, replaced by D11 |
| 718 | `an_identical_writer_cannot_reuse_a_sealed_publication` | returned at S2 by acceptance case "Two writers" |
| 744 | `recovery_retires_only_the_disputed_publication_not_a_same_key_successor` | removed, replaced by D11 |
| 827 | `a_conflict_during_ordered_validation_withholds_reuse_even_when_seal_sync_fails` | returned at S2 by acceptance case "Two writers" |
| 884 | `failed_archival_keeps_the_retired_lease_distinct_from_its_successor` | removed, replaced by D11 |
| 938 | `repeated_disagreements_survive_interrupted_archival_as_independent_pairs` | removed, replaced by D11 |
| 989 | `a_damaged_leased_manifest_cannot_lose_its_blobs_to_gc` | returned at S2 by acceptance case "Leased record survives" |
| 1005 | `damaged_quarantine_cannot_orphan_retired_readers_or_discard_the_disagreement` | returned at S2 by acceptance case "Two writers" |
| 1041 | `identical_republication_does_not_revalidate_a_retired_parent` | removed, replaced by D11 |
| 1097 | `a_historical_conflict_cannot_authorize_sweeping_a_new_lease_for_the_same_key` | removed, replaced by D11 |
| 1121 | `leases_pin_predecessors_and_never_upgrade_into_their_own_writer` | removed, replaced by D11 |
| 1179 | `comparison_streams_only_pinned_intact_artifacts_from_a_miss` | removed, replaced by D11 |
| 1216 | `lookup_isolates_a_later_missing_output_without_resolving_its_reads` | returned at S2 by S2 task 12 |
| 1267 | `changed_inputs_pin_intact_evidence_without_authorizing_reuse` | returned at S2 by acceptance case "Causal explanation" |
| 1308 | `equal_upstream_bytes_do_not_conflict_across_ordered_lineages` | returned at S2 by S2 task 12 |
| 1405 | `pinned_damaged_optional_value_blocks_reuse_until_unleased_quarantine_and_repair` | returned at S2 by acceptance case "Corrupted record" |
| 1457 | `pinned_optional_damage_during_resolution_withholds_hits_and_comparisons` | removed, replaced by D11 |
| 1478 | `pinned_optional_loss_during_recheck_blocks_parent_and_output_admission` | removed, replaced by D11 |
| 1519 | `pinned_republication_can_omit_a_damaged_optional_value_but_not_evict_a_reader` | removed, replaced by D11 |
| 1553 | `pinned_optional_io_error_does_not_retire_a_valid_generation` | returned at S2 by S2 task 12 |
| 1589 | `admitted_optional_outputs_accumulate_across_republication_and_gc` | removed, replaced by D11 |
| 1663 | `optional_admission_does_not_manufacture_a_deterministic_conflict` | removed, replaced by D11 |
| 1684 | `failed_materialization_preserves_the_previous_file_and_removes_only_its_own_temp` | returned at S2 by acceptance case "Interrupted target installation" |
| 1707 | `simultaneous_writers_serialize_with_gc_and_agree_or_isolate_both` | returned at S2 by acceptance case "Two writers" |
| 1762 | `a_lost_predecessor_cannot_authorize_publication_or_orphan_a_reader` | returned at S2 by S2 task 42 |
| 1798 | `third_same_path_executable_matches_effective_access_without_replacement` | returned at S2 by S2 task 43 |
| 1823 | `third_same_path_executable_rejects_links_directories_and_absent_outputs` | returned at S2 by S2 task 43 |
| 1839 | `third_distinct_executable_copy_needs_no_source_execute_permission` | returned at S2 by S2 task 43 |
| 1859 | `missing_executable_cannot_succeed_as_its_own_replacement` | returned at S2 by S2 task 43 |
| 1867 | `all_collection_positions_between_two_writers_obey_reader_and_rollback_rules` | returned at S2 by acceptance case "Slot and store models" |

### `src/cache/store/attacks/admission.rs`

| line | test | disposition |
|--:|---|---|
| 63 | `resolver_cannot_substitute_the_selected_publication_or_its_parents` | returned at S2 by S2 task 12 |
| 107 | `comparison_must_survive_later_resolvers_including_early_parent_rejection` | removed, replaced by D11 |
| 165 | `recheck_cannot_invalidate_a_parent_or_promoted_output_and_still_commit` | returned at S2 by S2 task 41 |
| 214 | `verification_io_is_not_silently_reclassified_as_a_cache_miss` | returned at S2 by S2 task 12 |
| 269 | `neither_conflict_inode_can_be_reinstalled_as_a_successor_before_or_after_archival` | returned at S2 by acceptance case "Two writers" |
| 347 | `an_untraceable_ancestor_blocks_sweeping_only_until_the_last_reference_is_released` | removed, replaced by D11 |
| 354 | `contract_same_key_substitution_cannot_release_a_referenced_publication` | removed, replaced by D11 |
| 361 | `contract_ambiguous_output_identity_does_not_hide_unrelated_obsolete_manifests` | removed, replaced by D11 |
| 383 | `boundary_direct_reader_of_a_substituted_ancestor_does_not_pin_obsolete_manifests` | removed, replaced by D11 |
| 489 | `archived_conflicts_cannot_stand_in_for_a_missing_live_predecessor` | removed, replaced by D11 |
| 582 | `pinned_archived_child_keeps_missing_successor_bytes_until_lineage_repair` | removed, replaced by D11 |
| 668 | `admission_journal_rejects_substituted_successors_before_resolving_reads` | removed, replaced by D11 |
| 716 | `journal_requires_published_evidence_for_an_optional_omission` | removed, replaced by D11 |
| 766 | `admission_journal_rechecks_pinned_parent_after_resolving_child_reads` | removed, replaced by D11 |
| 821 | `third_exact_retry_retires_only_the_interrupted_enrichments_predecessor` | removed, replaced by D11 |
| 862 | `third_recovery_requires_the_installed_successor_even_after_partial_transfer` | removed, replaced by D11 |
| 905 | `third_quarantined_enrichment_accepts_exact_repair_and_releases_unrelated_blobs` | removed, replaced by D11 |
| 955 | `third_unreferenced_quarantined_enrichment_releases_obsolete_blobs` | removed, replaced by D11 |
| 977 | `third_obsolete_installed_enrichment_needs_no_quarantining_lookup` | removed, replaced by D11 |
| 1001 | `third_archived_conflict_does_not_retain_an_abandoned_same_key_successor` | removed, replaced by D11 |
| 1026 | `third_pending_enrichment_allows_damaged_optional_omission_only_after_reader_release` | removed, replaced by D11 |
| 1067 | `third_reenrichment_after_optional_omission_retires_the_original_parent_witness` | removed, replaced by D11 |
| 1117 | `third_covering_reenrichment_of_a_pending_omission_retires_both_witnesses` | removed, replaced by D11 |
| 1204 | `third_pending_omission_isolates_deterministic_conflict_even_with_reader` | removed, replaced by D11 |
| 1218 | `third_damaged_installed_enrichment_isolates_conflict_even_with_reader` | removed, replaced by D11 |
| 1241 | `third_collection_reconciles_a_sealed_damaged_enrichment_before_tracing_readers` | removed, replaced by D11 |
| 1302 | `third_interrupted_partial_covering_then_interrupted_restore_reconciles_both_leases` | removed, replaced by D11 |
| 1357 | `third_covering_only_the_omission_preserves_the_archived_parents_outputs` | removed, replaced by D11 |
| 1412 | `third_installed_covering_advances_with_an_optional_output_still_omitted` | removed, replaced by D11 |
| 1443 | `third_quarantined_partial_covering_transfers_its_lease_on_restore_and_restart` | removed, replaced by D11 |
| 1512 | `third_quarantined_covering_rejects_superset_repromotion_and_preserves_exact_repair` | removed, replaced by D11 |
| 1655 | `third_failed_omission_write_leaves_no_orphan_covering` | removed, replaced by D11 |
| 1660 | `third_failed_covering_write_keeps_the_live_omission_witness` | removed, replaced by D11 |
| 1665 | `third_interrupted_same_byte_covering_retry_recovers_the_installed_inode` | removed, replaced by D11 |
| 1693 | `third_interrupted_covering_replacement_keeps_the_pending_omission_installed` | removed, replaced by D11 |
| 1770 | `third_interrupted_covering_transfer_reconciles_recorded_witnesses_on_reopen` | removed, replaced by D11 |
| 1838 | `third_interrupted_restore_retires_only_the_recorded_omission_lease` | removed, replaced by D11 |
| 1889 | `third_collection_finishes_interrupted_enrichment_with_or_without_a_new_reader` | removed, replaced by D11 |
| 1917 | `resolve_enriched_successor_releases_unrelated_blobs_only_after_exact_repair` | removed, replaced by D11 |
| 1964 | `resolve_enrichment_preserves_a_missing_same_key_predecessors_distinct_companion` | removed, replaced by D11 |
| 1986 | `resolve_enrichment_cannot_replace_a_live_reader_through_a_substituted_slot_lock` | removed, replaced by D11 |
| 2013 | `pinned_unrelated_archive_does_not_retain_a_lost_successors_companion` | removed, replaced by D11 |
| 2038 | `an_intact_archive_chain_does_not_pin_an_unrelated_generation_or_its_blob` | removed, replaced by D11 |
| 2109 | `a_shared_predecessor_does_not_prevent_reclaiming_an_independent_obsolete_branch` | removed, replaced by D11 |
| 2129 | `contract_only_observed_differences_can_name_a_changed_input` | returned at S2 by S2 task 38 |
| 2204 | `contract_retained_comparison_keeps_its_own_unknown_cause` | returned at S2 by S2 task 38 |
| 2228 | `only_an_eligible_divergence_can_supply_a_comparison_and_changed_input` | removed, replaced by D11 |
| 2266 | `quarantining_a_symlink_never_follows_it_or_blocks_a_clean_publication` | returned at S2 by S2 task 12 |
| 2339 | `loss_or_substitution_after_seal_sync_failure_never_reopens_the_dispute` | returned at S2 by acceptance case "Two writers" |
| 2385 | `legacy_seal_without_valid_identity_cannot_admit_a_reader_or_child` | returned at S2 by S2 task 12 |
| 2439 | `a_disputed_first_record_does_not_shadow_an_independent_matching_candidate` | returned at S2 by S2 task 12 |
| 2462 | `an_unidentified_archive_is_not_a_rejection_even_with_a_decoy_file` | removed, replaced by D11 |
| 2493 | `active_reader_gc_cannot_trace_a_different_valid_record_or_lock_in_its_place` | returned at S2 by acceptance case "Leased record survives" |
| 2517 | `incomplete_or_substituted_archives_preserve_both_sides_and_retired_readers` | removed, replaced by D11 |

### `src/cache/store/tests.rs`

| line | test | disposition |
|--:|---|---|
| 83 | `divergent_candidates_reuse_read_storage_without_overwriting_comparison_evidence` | returned at S2 by S2 task 12 |
| 152 | `store_publish_lookup_and_hard_link_materialization` | returned at S2 by acceptance case "Materialization fallback" |
| 260 | `executable_installation_is_independent_of_the_source_inode` | returned at S2 by S2 task 43 |
| 282 | `fault_injection_mid_build_input_mutation_withholds_publication` | returned at S2 by acceptance case "Mandatory bundle" |
| 332 | `fault_injection_missing_dwo_and_corrupt_blob_isolate_generation` | returned at S2 by acceptance case "Corrupted record" |
| 401 | `tampered_readonly_blob_is_rejected_even_at_the_original_length` | returned at S2 by acceptance case "Corrupted record" |
| 462 | `fault_injection_concurrent_conflict_and_unwritable_degradation` | returned at S2 by acceptance case "Two writers" |
| 537 | `cache_writes_degrade_only_with_complete_requested_outputs` | returned at S2 by acceptance case "Mandatory bundle" |
| 592 | `exhaustive_fsm_gc_respects_reader_leases_and_sweeps_unreachable_blobs` | returned at S2 by acceptance case "Leased record survives" |
| 696 | `store_dir_resolution_precedence_and_policy_ledger_persistence` | returned at S1 by S1 task 12 |
| 748 | `stage_artifact_file_and_optional_artifact_outcomes` | returned at S2 by S2 task 41 |
| 837 | `exhaustive_fsm_matches_generation_publication_tla_invariants` | returned at S2 by acceptance case "Slot and store models" |
| 944 | `store_rejects_incomplete_symlinks_and_mismatched_snapshot_lookup` | returned at S2 by S2 task 41 |

### `src/codegen_policy/client.rs`

| line | test | disposition |
|--:|---|---|
| 401 | `unexpected_response_maps_adapter_error_and_protocol_mismatch` | returned at S2 by S2 task 31 |
| 422 | `spawn_binary_reports_io_error_for_missing_executable` | returned at S1 by acceptance case "Damaged adapter" |
| 431 | `client_ipc_round_trip_exercises_all_commands` | removed, replaced by D24 |

### `src/codegen_policy/mod.rs`

| line | test | disposition |
|--:|---|---|
| 281 | `eligible_dev_and_test_units_select_v1_all_passes` | removed, replaced by D3 |
| 304 | `exclusions_target_release_and_host_roles_fall_back_with_exact_reason` | returned at S1 by acceptance case "Ungranted capabilities" |
| 370 | `unknown_exclusion_bits_and_unknown_policy_version_fail_closed` | returned at S1 by S1 task 11 |
| 387 | `pass_mask_parser_handles_r4_ablation_and_rejects_unknown_bits` | removed, replaced by D2 |

### `src/codegen_policy/worker_tests.rs`

| line | test | disposition |
|--:|---|---|
| 95 | `syntax_rejects_forged_stale_and_closed_document_versions_without_replacing_text` | returned at S4 by S4 task 2 |
| 155 | `syntax_diagnostics_locate_the_virtual_document_at_the_original_crlf_eof` | returned at S4 by S4 task 5 |
| 177 | `semantic_worker_limits_arguments_and_serves_only_current_in_memory_text` | returned at S4 by acceptance case "No unsaved bytes at rest" |
| 267 | `linked_module_definition_uses_the_open_target_path_and_bytes_on_repeat` | returned at S4 by acceptance case "Proxy transparency" |
| 290 | `linked_module_symbols_follow_close_and_reopen_with_an_unchanged_root` | returned at S4 by acceptance case "Proxy transparency" |
| 352 | `linked_module_conflicting_open_aliases_block_definition_and_rename_until_close` | removed, replaced by D12 |
| 407 | `path_attribute_through_escaped_symlink_uses_open_unsaved_helper` | returned at S4 by acceptance case "Proxy transparency" |
| 448 | `path_attribute_through_escaped_symlink_outside_workspace_is_not_served_from_overlay` | removed, replaced by D12 |
| 491 | `damaged_frame_exits_nonzero_instead_of_claiming_success` | returned at S1 by S1 task 8 |
| 553 | `compiler_diagnostics_preserve_rustc_source_labels_and_locations` | returned at S2 by acceptance case "Message stream agreement" |
| 558 | `compiler_diagnostics_preserve_rustc_json_records` | returned at S2 by acceptance case "Message stream agreement" |
| 579 | `color_spelling_preserves_the_route_and_rustc_diagnostics_before_and_after_parsing` | returned at S2 by acceptance case "Message stream agreement" |
| 634 | `extra_filename_uses_rustc_output_names_for_every_spelling_and_the_last_override` | returned at S1 by acceptance case "Emit kinds" |
| 715 | `extra_filename_repack_tracks_its_own_split_debug_files_and_excludes_neighbors` | returned at S2 by acceptance case "Invariant matrix" |
| 886 | `resolve_mixed_link_rejects_magic_only_rlib_over_ipc` | removed, replaced by D26 |
| 895 | `resolve_mixed_link_requires_the_last_rlib_member_over_ipc` | removed, replaced by D26 |
| 908 | `resolve_mixed_link_requires_complete_embedded_metadata_over_ipc` | removed, replaced by D26 |
| 955 | `contract_link_requires_every_fresh_split_debug_companion_over_ipc` | returned at S2 by acceptance case "Invariant matrix" |
| 1048 | `compiler_option_errors_match_rustc_only_on_the_wire_and_leave_the_worker_usable` | returned at S1 by acceptance case "Role identity" |
| 1146 | `compile_records_positive_and_absent_inputs_and_refuses_stale_or_failed_outputs` | returned at S2 by S2 task 14 |
| 1205 | `requested_codegen_flags_win_over_negotiated_dev_path_and_check_never_links` | returned at S1 by acceptance case "`check` without restart" |
| 1244 | `missing_companion_and_changed_auto_traits_force_fresh_svh_across_processes` | returned at S2 by acceptance case "Invariant matrix" |
| 1366 | `boundary_layout_rejects_only_selected_non_utf8_paths_before_config_discovery` | removed, replaced by D51 |
| 1449 | `offline_layout_matches_vendor_identity_and_rejects_wrong_versions` | returned at S2 by acceptance case "Package metadata agreement" |
| 1486 | `offline_inventory_skips_missing_directory_packages_but_rejects_tampering_and_recovers` | returned at S2 by S2 task 7 |
| 1587 | `syntax_recovers_completed_items_and_semantic_rename_never_replaces_path_prefixes` | returned at S4 by acceptance case "Proxy transparency" |
| 1638 | `pinned_external_pointer_call_requires_reference` | removed, replaced by D2 |
| 1647 | `pinned_nested_aliased_pointer_call_uses_adjusted_abi` | removed, replaced by D2 |
| 1660 | `pinned_rust_callbacks_keep_dev_policy_even_with_unused_external_pointer` | removed, replaced by D2 |
| 1682 | `pinned_imported_external_method_requires_reference_for_both_call_forms` | removed, replaced by D2 |
| 1724 | `native_routes_preserve_external_abi_and_distinguish_test_from_check` | returned at S1 by acceptance case "C ABI both directions" |
| 1786 | `navigation_does_not_typecheck_unrelated_bodies_or_hide_errors_from_diagnostics` | returned at S4 by acceptance case "Proxy transparency" |
| 1827 | `closed_source_drift_rejects_every_rename_edit_even_when_the_identifier_is_unchanged` | returned at S4 by acceptance case "Closed target change" |
| 1853 | `repair_syntax_distinguishes_leading_parents_but_not_in_root_cancellation` | removed, replaced by D12 |
| 1881 | `repair_syntax_uses_requested_edition_for_initial_and_recovery_parses` | returned at S5 by acceptance case "Parse verdict parity" |
| 1927 | `repair_rename_validates_keywords_in_the_active_edition` | returned at S4 by S4 task 4 |
| 1952 | `repair_rename_edits_each_import_and_reexport_and_recompiles` | returned at S4 by S4 task 8 |
| 2019 | `repair_rename_refuses_the_whole_edit_for_aliases_or_expanded_references` | returned at S4 by acceptance case "Incomplete rename" |
| 2056 | `repair_completion_excludes_unrelated_bodies_later_lets_and_sibling_blocks` | returned at S4 by acceptance case "Proxy transparency" |
| 2086 | `repair_dot_completion_uses_resolved_shadow_and_only_accessible_receiver_methods` | returned at S7 by acceptance case "Completion members" |
| 2117 | `repair_environment_selector_cuts_off_before_an_obsolete_include` | returned at S2 by acceptance case "Invariant matrix" |
| 2177 | `repair_vendor_requires_exact_replacement_and_locked_checksum_for_each_origin` | returned at S2 by S2 task 7 |
| 2242 | `repair_same_host_registry_cache_cannot_impersonate_another_index` | returned at S2 by S2 task 7 |
| 2265 | `repair_checked_mir_reuses_invariant_work_but_recomputes_cfg_and_new_bodies` | removed, replaced by D2 |
| 2362 | `repair_manifest_lints_keep_dev_eligibility_and_user_opt_level_zero_wins` | removed, replaced by D2 |
| 2401 | `repair_rename_refuses_unindexed_uses_and_shorthand_with_two_bindings` | returned at S4 by acceptance case "Incomplete rename" |
| 2444 | `repair_generated_inputs_validate_prebound_environment_before_source_files` | returned at S2 by S2 task 14 |

### `src/codegen_policy/worker_tests/archive.rs`

| line | test | disposition |
|--:|---|---|
| 77 | `third_ipc_rejects_rlib_with_only_original_metadata` | removed, replaced by D26 |
| 97 | `third_ipc_rejects_rlib_with_link_metadata_but_no_codegen_object` | removed, replaced by D26 |
| 120 | `third_ipc_rejects_single_version_byte_change_in_rlib_metadata` | removed, replaced by D26 |
| 211 | `third_ipc_staticlib_accepts_a_native_namesake_but_still_requires_the_real_cgu` | removed, replaced by D26 |

### `src/codegen_policy/worker_tests/link_set.rs`

| line | test | disposition |
|--:|---|---|
| 66 | `pinned_link_rejects_an_rlib_hardlinked_over_the_cdylib` | removed, replaced by D26 |
| 137 | `pinned_link_rejects_an_empty_executable` | removed, replaced by D26 |
| 142 | `pinned_link_rejects_a_truncated_executable_with_intact_elf_headers` | removed, replaced by D26 |
| 147 | `pinned_link_rejects_a_binary_without_execute_permission` | removed, replaced by D26 |
| 192 | `resolve_link_checks_effective_execute_access_for_0641_over_ipc` | removed, replaced by D26 |
| 197 | `resolve_link_checks_effective_execute_access_for_0655_over_ipc` | removed, replaced by D26 |
| 202 | `resolve_link_preserves_complete_pie_and_non_pie_executables_over_ipc` | returned at S1 by S1 task 8 |
| 239 | `third_link_rejects_a_dynamic_offset_distinct_from_the_load_mapping_over_ipc` | removed, replaced by D26 |
| 370 | `resolve_link_rejects_a_real_pie_substituted_for_a_cdylib_over_ipc` | removed, replaced by D26 |
| 375 | `resolve_link_rejects_pie_flags_even_without_interpreter_or_entry_over_ipc` | removed, replaced by D26 |
| 383 | `pinned_link_does_not_claim_a_linker_created_cgu_neighbor` | returned at S2 by S2 task 41 |
| 407 | `emission_mir_only_reports_the_binary_crates_mir_body_without_linking_over_ipc` | returned at S1 by acceptance case "Emit kinds" |
| 441 | `emission_blocked_mir_write_prevents_linking_over_ipc` | returned at S2 by acceptance case "Mandatory bundle" |
| 479 | `emission_link_and_neighbors_cannot_replace_a_requested_file_over_ipc` | returned at S2 by acceptance case "Mandatory bundle" |
| 582 | `emission_link_requires_each_codegen_unit_not_just_one_ir_file_over_ipc` | returned at S1 by acceptance case "Emit kinds" |
| 642 | `boundary_link_requires_every_effective_crate_output_over_ipc` | returned at S2 by acceptance case "Mandatory bundle" |
| 723 | `boundary_test_link_needs_the_harness_not_a_library_neighbor` | returned at S2 by acceptance case "Mandatory bundle" |

### `src/codegen_policy/worker_tests/renew.rs`

| line | test | disposition |
|--:|---|---|
| 50 | `contract_repack_requires_current_generic_and_inline_source_positions` | returned at S2 by acceptance case "Invariant matrix" |
| 133 | `contract_repack_rejects_moved_inline_panic_with_fixed_generic_body` | returned at S2 by acceptance case "Invariant matrix" |
| 209 | `metadata_reuse_stops_before_an_unobservable_proc_macro_read_on_both_routes` | returned at S2 by acceptance case "Macro reads a package file" |
| 283 | `only_selected_externs_determine_policy_not_neighboring_shared_objects` | removed, replaced by D2 |
| 312 | `a_reexported_macro_forces_reference_before_abi_fallback_and_prevents_reuse` | returned at S2 by S2 task 14 |
| 349 | `rename_does_not_replay_external_expansion_from_a_metadata_reexport` | returned at S4 by acceptance case "Macro server stays off" |
| 435 | `abi_fallback_does_not_replay_an_attribute_macro` | removed, replaced by D8 |
| 440 | `macro_and_inherited_child_stdout_cannot_damage_worker_frames` | returned at S2 by S2 task 31 |
| 448 | `canonical_binding_includes_every_alternative_and_nested_capture_without_shadowing` | returned at S4 by S4 task 8 |
| 600 | `local_rename_preserves_field_roles_of_both_spellings` | returned at S4 by S4 task 8 |
| 643 | `scoped_rename_edits_only_the_selected_binding_in_disjoint_scopes` | returned at S4 by S4 task 8 |
| 724 | `local_references_exclude_field_roles_and_unrelated_bindings_of_either_spelling` | returned at S4 by S4 task 8 |
| 758 | `shorthand_blocks_only_its_own_field_and_binding_not_an_independent_reference_search` | returned at S4 by S4 task 8 |
| 807 | `scoped_rename_refuses_capture_in_either_direction_even_when_both_programs_compile` | returned at S4 by acceptance case "Incomplete rename" |
| 851 | `scoped_rename_refuses_a_macro_argument_with_a_second_unmapped_meaning` | returned at S4 by acceptance case "Incomplete rename" |
| 869 | `compiling_patterns_must_still_resolve_to_the_renamed_binding` | returned at S4 by acceptance case "Incomplete rename" |
| 912 | `unmappable_uses_cannot_certify_partial_references_or_rename` | returned at S4 by acceptance case "Incomplete rename" |
| 970 | `only_the_participating_target_can_certify_overlay_diagnostics` | removed, replaced by D12 |
| 1013 | `inferred_binary_requires_an_entry_point_but_explicit_library_does_not` | removed, replaced by D12 |
| 1056 | `a_standalone_unknown_target_needs_an_explicit_owner_type_for_certification` | removed, replaced by D12 |
| 1074 | `pinned_rename_refuses_every_edit_for_a_linked_external_definition` | returned at S4 by S4 task 1 |
| 1097 | `linked_module_equal_open_aliases_block_rename_until_close` | removed, replaced by D12 |
| 1142 | `dangling_link_open_alias_blocks_rename` | removed, replaced by D12 |
| 1186 | `pinned_rename_revalidates_a_warm_directory_link_with_identical_bytes` | returned at S4 by S4 task 1 |
| 1259 | `pinned_rename_refuses_a_same_byte_local_link_retarget_until_refresh` | returned at S4 by S4 task 1 |
| 1333 | `pinned_rename_refuses_when_a_directory_link_is_replaced_by_a_regular_file` | returned at S4 by S4 task 1 |
| 1432 | `pinned_rename_refuses_a_same_byte_link_retarget_when_rustc_args_disable_the_warm_cache` | returned at S4 by S4 task 1 |
| 1538 | `admission_navigation_never_attributes_routed_definitions_to_an_unrelated_overlay` | removed, replaced by D12 |
| 1609 | `external_navigation_requires_the_physical_module_identity` | removed, replaced by D12 |
| 1700 | `admission_navigation_requires_the_module_to_still_resolve_to_the_routed_overlay` | removed, replaced by D12 |
| 1800 | `resolve_rename_rejects_a_warm_internal_retarget_even_with_identical_bytes` | returned at S4 by S4 task 1 |
| 1843 | `resolve_rename_refuses_a_cold_internal_path_mismatch_on_disk_or_under_an_overlay` | returned at S4 by acceptance case "Incomplete rename" |
| 1933 | `third_diagnostics_use_the_unsaved_routed_root_instead_of_a_clean_disk_alias` | returned at S4 by acceptance case "Diagnostics mode" |
| 1957 | `third_rename_rechecks_the_requested_document_even_when_the_open_path_is_normalized` | returned at S4 by S4 task 1 |
| 1977 | `third_rename_rechecks_the_explicit_absolute_root_on_warm_reuse` | returned at S4 by S4 task 1 |
| 1993 | `third_rename_preserves_the_synced_spelling_until_close_and_reopen` | returned at S4 by acceptance case "Same-version reopen" |
| 2041 | `third_rename_refuses_cold_document_and_root_mismatches_independently` | removed, replaced by D12 |
| 2063 | `third_rename_accepts_only_matching_virtual_suffixes_without_creating_them` | removed, replaced by D12 |
| 2079 | `pinned_rename_does_not_treat_a_dangling_link_as_a_new_document` | returned at S4 by S4 task 1 |
| 2104 | `pinned_rename_requires_a_local_destination_for_an_unsaved_document` | returned at S4 by S4 task 1 |
| 2152 | `closed_module_changes_invalidate_warm_analysis_even_for_an_unchanged_overlay` | returned at S4 by acceptance case "Pull identity" |
| 2190 | `signature_indices_follow_argument_spans_not_commas_inside_expressions` | returned at S4 by S4 task 8 |
| 2260 | `layout_uses_cargo_config_priority_and_workspace_relative_build_outputs` | returned at S2 by S2 task 7 |
| 2342 | `included_configs_take_effect_before_their_owner_and_resolve_paths_from_their_location` | returned at S2 by S2 task 7 |

### `src/codegen_policy/worker_tests/staticlib.rs`

| line | test | disposition |
|--:|---|---|
| 20 | `third_staticlib_rejects_llvm_stream_extending_past_member_over_ipc` | removed, replaced by D26 |
| 34 | `third_staticlib_rejects_raw_bitcode_magic_without_payload_over_ipc` | removed, replaced by D26 |

### `src/lsp/mod.rs`

| line | test | disposition |
|--:|---|---|
| 89 | `json_rpc_header_borrows_valid_and_rejects_malformed_or_wrong_version` | returned at S4 by S4 task 4 |

### `src/measurement/edits.rs`

| line | test | disposition |
|--:|---|---|
| 453 | `sequence_matches_exact_section_9_4_distribution_and_is_deterministic` | returned at S2 by S2 task 32 |
| 501 | `all_five_archetypes_materialize_and_apply_all_100_edits` | returned at S2 by S2 task 32 |
| 566 | `feature_selection_edits_toggle_manifest_defaults` | returned at S2 by S2 task 32 |

### `src/measurement/resources.rs`

| line | test | disposition |
|--:|---|---|
| 414 | `physical_storage_deduplicates_hard_links_across_roots_and_tracks_peak` | returned at S2 by acceptance case "Storage and CPU accounting" |
| 471 | `parse_proc_stat_handles_spaces_and_parentheses_in_comm` | returned at S2 by S2 task 16 |
| 495 | `self_and_tree_cpu_time_and_cpython_probe_succeed` | returned at S3 by S3 task 8 |

### `src/measurement/stats.rs`

| line | test | disposition |
|--:|---|---|
| 250 | `insufficient_samples_cannot_support_a_comparison` | returned at S2 by acceptance case "Paired interval" |
| 260 | `percentile_is_the_first_latency_covering_nineteen_in_twenty` | returned at S2 by S2 task 36 |
| 284 | `median_handles_empty_odd_even_and_near_max_durations` | returned at S2 by S2 task 36 |
| 314 | `geometric_mean_rejects_invalid_and_matches_exact_power` | returned at S3 by S3 task 8 |
| 332 | `paired_ratio_ci95_is_deterministic_ordered_and_scale_invariant` | returned at S2 by acceptance case "Paired interval" |
| 378 | `break_even_uses_ceiling_division_and_rejects_non_savings` | returned at S3 by S3 task 8 |

### `src/measurement/workloads.rs`

| line | test | disposition |
|--:|---|---|
| 620 | `order_book_smoke_and_env_input` | returned at S3 by acceptance case "Same calculation in every arm" |
| 637 | `order_book_quantity_overflow_panics_in_checked_build` | returned at S3 by S3 task 22 |
| 798 | `byte_parser_smoke_and_env_input` | returned at S3 by acceptance case "Same calculation in every arm" |
| 815 | `byte_parser_oob_panics` | returned at S3 by S3 task 22 |
| 932 | `iterator_pipeline_smoke_and_env_input` | returned at S3 by acceptance case "Same calculation in every arm" |
| 953 | `iterator_pipeline_overflow_panics` | returned at S3 by S3 task 22 |
| 1024 | `order_book_matches_pure_cpython_and_detects_overflow` | returned at S3 by S3 task 22 |
| 1054 | `byte_parser_matches_pure_cpython_and_reuses_buffer` | returned at S3 by acceptance case "Same calculation in every arm" |
| 1072 | `iterator_pipeline_matches_pure_cpython_and_detects_overflow` | returned at S3 by S3 task 22 |
| 1141 | `order_book_reopen_preserves_fixed_price_level_and_checksum` | returned at S3 by acceptance case "Same calculation in every arm" |
| 1174 | `order_book_large_quantity_checksum_does_not_overflow` | returned at S3 by S3 task 22 |
| 1199 | `iterator_pipeline_large_valid_value_checksum_does_not_overflow` | returned at S3 by S3 task 22 |

### `src/plan/build_script.rs`

| line | test | disposition |
|--:|---|---|
| 225 | `failed_script_discards_prior_directives_and_rejects_non_link_flags` | returned at S2 by S2 task 10 |
| 239 | `preserves_directive_order_across_new_and_legacy_syntax` | returned at S2 by acceptance case "Build-script agreement" |
| 288 | `detects_missing_rerun_if_changed_and_rejects_malformed_or_oversized` | returned at S2 by S2 task 10 |

### `src/plan/lock.rs`

| line | test | disposition |
|--:|---|---|
| 563 | `v1_root_participates_in_dependency_validation` | returned at S2 by S2 task 8 |
| 578 | `parses_cargo_lock_v1_through_v4` | returned at S2 by S2 task 8 |
| 665 | `does_not_split_on_embedded_package_header_in_strings` | returned at S2 by S2 task 8 |
| 687 | `rejects_invalid_lockfiles` | returned at S2 by S2 task 8 |

### `src/plan/manifest/packages/tests.rs`

| line | test | disposition |
|--:|---|---|
| 57 | `contract_git_selector_changes_invalidate_the_saved_lock_edge` | returned at S2 by S2 task 8 |
| 104 | `contract_git_aliases_use_their_own_reference_among_same_url_edges` | returned at S2 by S2 task 8 |
| 168 | `contract_inherited_git_references_need_a_lock_edge` | returned at S2 by S2 task 8 |
| 212 | `contract_conflicting_git_references_are_not_silently_discarded` | returned at S2 by S2 task 7 |
| 254 | `contract_default_members_expand_all_patterns_without_crossing_components` | returned at S2 by S2 task 7 |
| 280 | `contract_unmatched_or_unsupported_defaults_cannot_leave_a_partial_plan` | returned at S2 by S2 task 7 |
| 293 | `boundary_default_glob_rejects_every_saved_nonmember_directory` | returned at S2 by S2 task 7 |
| 327 | `boundary_default_glob_includes_directories_known_only_from_manifests` | returned at S2 by S2 task 7 |
| 348 | `resolve_literal_default_reenters_a_saved_relative_member` | returned at S2 by S2 task 7 |
| 374 | `resolve_declared_members_match_saved_aliases_in_both_directions` | returned at S2 by S2 task 7 |
| 402 | `third_selected_tool_links_the_saved_member_across_workspace_reentry` | returned at S2 by S2 task 9 |
| 446 | `third_root_path_dependency_distinguishes_reentry_from_sibling_and_registry` | returned at S2 by S2 task 7 |
| 537 | `third_root_path_library_identity_matches_relative_and_absolute_spellings` | returned at S2 by S2 task 9 |
| 579 | `third_root_path_library_rejects_duplicate_relative_and_absolute_declarations` | returned at S2 by S2 task 7 |
| 603 | `resolve_member_exclusions_distinguish_reentry_from_an_external_exact_key` | returned at S2 by S2 task 7 |
| 641 | `pinned_reentering_member_accepts_exact_defaults_with_or_without_a_glob` | returned at S2 by S2 task 7 |
| 666 | `pinned_default_glob_rejects_clamped_nonmember_file_even_with_package_filter` | returned at S2 by S2 task 7 |
| 684 | `pinned_default_glob_rejects_clamped_manifest_only_ancestor_even_with_package_filter` | returned at S2 by S2 task 7 |
| 729 | `pinned_unqualified_dependency_cannot_retain_a_removed_registry_edge` | returned at S2 by S2 task 8 |
| 795 | `emission_default_glob_checks_saved_files_that_reenter_the_workspace` | returned at S2 by S2 task 7 |
| 837 | `emission_default_glob_checks_manifest_only_ancestors_that_reenter_the_workspace` | returned at S2 by S2 task 7 |
| 881 | `boundary_explicit_package_replaces_valid_defaults_but_cannot_bypass_invalid_ones` | returned at S2 by S2 task 7 |

### `src/plan/manifest/profiles/tests.rs`

| line | test | disposition |
|--:|---|---|
| 58 | `pinned_release_package_overflow_checks_match_version_components` | returned at S2 by S2 task 9 |
| 93 | `pinned_package_override_preserves_inheritance_and_wildcard_scope` | returned at S2 by S2 task 9 |
| 113 | `pinned_invalid_package_specs_cannot_silently_drop_overflow_checks` | returned at S2 by S2 task 9 |
| 141 | `pinned_overlapping_package_specs_cannot_choose_safety_by_key_order` | returned at S2 by S2 task 9 |
| 193 | `resolve_unused_nonmember_overrides_do_not_reject_top` | returned at S2 by S2 task 9 |
| 202 | `resolve_direct_and_transitive_overlaps_point_to_the_conflicting_config_selector` | returned at S2 by S2 task 9 |
| 215 | `resolve_manifest_overlap_points_to_the_second_matching_selector` | returned at S2 by S2 task 9 |
| 222 | `third_distinct_selectors_conflict_only_for_planned_packages` | returned at S2 by S2 task 9 |
| 251 | `third_inherited_conflict_identifies_the_selected_child_rule` | returned at S2 by S2 task 9 |
| 276 | `third_inherited_unversioned_and_versioned_rules_are_distinct` | returned at S2 by S2 task 9 |
| 287 | `third_equivalent_selectors_merge_fields_above_wildcards` | returned at S2 by S2 task 9 |

### `src/plan/manifest/targets/tests.rs`

| line | test | disposition |
|--:|---|---|
| 34 | `pinned_default_roots_ignore_library_requirements_without_enabling_the_bin` | returned at S2 by S2 task 8 |
| 74 | `pinned_all_targets_gates_only_non_libraries_on_the_same_feature` | returned at S2 by S2 task 8 |
| 116 | `pinned_target_paths_clamp_absolute_parents_but_preserve_relative_escape` | returned at S2 by S2 task 39 |
| 135 | `pinned_default_glob_rejects_above_root_reentry_but_not_external_siblings` | returned at S2 by S2 task 7 |

### `src/plan/manifest/tests.rs`

| line | test | disposition |
|--:|---|---|
| 32 | `same_version_sources_and_renames_are_not_interchangeable` | returned at S2 by acceptance case "Compiler argument agreement" |
| 74 | `unsupported_configuration_and_special_linking_cannot_extend_reuse` | returned at S1 by acceptance case "Compiler wrapper" |
| 155 | `cargo_cfg_checks_reject_typos_without_a_custom_list` | returned at S2 by acceptance case "Compiler argument agreement" |
| 172 | `cargo_cfg_checks_merge_custom_and_inactive_features_but_not_private_dependencies` | returned at S2 by acceptance case "Compiler argument agreement" |
| 195 | `cargo_cfg_checks_key_inactive_declarations_independently_of_activation` | returned at S2 by S2 task 14 |
| 209 | `manifest_lint_levels_change_compilation_and_identity` | returned at S2 by acceptance case "Compiler argument agreement" |
| 238 | `inherited_lint_priority_precedes_user_flags_without_leaking_to_dependencies` | returned at S2 by acceptance case "Compiler argument agreement" |
| 305 | `only_non_path_dependencies_cap_manifest_and_environment_lints` | returned at S2 by acceptance case "Compiler argument agreement" |
| 335 | `invalid_lint_policies_cannot_be_silently_ignored` | returned at S2 by S2 task 7 |
| 360 | `binaries_in_macro_packages_use_target_flags_and_a_host_library` | returned at S2 by acceptance case "Compiler argument agreement" |
| 436 | `inactive_edges_contribute_features_only_to_resolver_one_not_scheduled_units` | returned at S2 by acceptance case "Compiler argument agreement" |
| 479 | `explicit_zero_profile_is_not_implicit_dev_optimization` | removed, replaced by D3 |
| 522 | `explicit_zero_build_and_wildcard_overrides_are_scoped_to_their_dependencies` | returned at S2 by acceptance case "Compiler argument agreement" |
| 555 | `explicit_zero_codegen_flags_select_reference_before_identity` | removed, replaced by D3 |
| 583 | `host_features_split_only_with_modern_resolvers` | returned at S2 by acceptance case "Compiler argument agreement" |
| 628 | `boundary_all_targets_preserve_the_union_of_enabled_harnesses` | returned at S2 by S2 task 9 |
| 695 | `boundary_disabled_harnesses_leave_aggregate_builds_as_no_ops` | returned at S2 by S2 task 9 |
| 714 | `boundary_test_requirement_uses_the_renamed_target_dependency_not_the_build_feature` | returned at S2 by S2 task 9 |
| 752 | `boundary_optional_requirements_follow_activation_and_transitive_features` | returned at S2 by S2 task 9 |
| 785 | `contract_benches_select_enabled_targets_independently_of_tests` | returned at S2 by acceptance case "Bench agreement" |
| 846 | `contract_benches_skip_disabled_libraries_even_without_other_targets` | returned at S2 by acceptance case "Bench agreement" |
| 858 | `contract_harness_builds_unwind_through_dependencies_before_user_flags` | returned at S2 by acceptance case "Compiler argument agreement" |
| 939 | `contract_mixed_roots_do_not_share_incompatible_panic_strategies` | returned at S2 by acceptance case "Compiler argument agreement" |
| 973 | `contract_shared_generators_have_one_owner_per_effective_output` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1035 | `target_filter_does_not_make_a_test_harness_out_of_a_build` | returned at S2 by S2 task 9 |
| 1083 | `dependency_only_generators_precede_every_consumer` | returned at S2 by acceptance case "Build-script agreement" |
| 1122 | `inherited_defaults_follow_the_member_edition_and_preserve_additive_features` | returned at S2 by acceptance case "Package metadata agreement" |
| 1177 | `features_reach_a_fixed_point_across_diamond_edges` | returned at S2 by acceptance case "Package metadata agreement" |
| 1231 | `missing_manifests_and_non_library_edges_cannot_disappear` | returned at S2 by S2 task 7 |
| 1246 | `aliases_bind_distinct_versions_from_the_owners_lock_edges` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1292 | `generated_outputs_use_selected_directories_but_inherit_profile_env` | returned at S2 by acceptance case "Build-script agreement" |
| 1325 | `generated_outputs_distinguish_profile_names_only_when_observable` | returned at S2 by S2 task 9 |
| 1356 | `generated_outputs_use_the_target_of_the_consumer_not_the_script_compiler` | returned at S2 by acceptance case "Build-script agreement" |
| 1404 | `generated_outputs_reject_invalid_profile_components_in_each_source` | returned at S2 by S2 task 7 |
| 1440 | `generated_outputs_reject_target_paths_instead_of_triples` | returned at S2 by acceptance case "Refusal before any effect" |
| 1466 | `build_profile_overrides_do_not_leak_to_tests` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1493 | `unselected_optional_and_inactive_target_edges_are_not_compiled` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1523 | `no_target_evidence_cannot_fabricate_a_library` | returned at S2 by S2 task 8 |
| 1530 | `feature_cfg_changes_configuration_but_not_unrelated_units` | returned at S2 by S2 task 9 |
| 1547 | `discovers_only_real_targets_and_honors_named_test_scope` | returned at S2 by S2 task 8 |
| 1607 | `rustflags_cfg_changes_config_id` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1643 | `distinguishes_lto_false_from_off` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1668 | `dev_policy_env_overrides_toml_and_rejects_invalid` | removed, replaced by D2 |
| 1714 | `unclassified_flag_forces_fallback` | returned at S1 by S1 task 11 |
| 1733 | `never_merges_lib_and_test_units` | returned at S1 by acceptance case "Test units" |
| 1773 | `resolves_workspace_members_lockfile_and_rustflags_precedence` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1877 | `plan_workspace_and_profiles_handle_overrides_and_exclusions` | returned at S2 by acceptance case "Compiler argument agreement" |
| 1983 | `rustflags_env_target_and_error_paths_fail_closed` | returned at S2 by S2 task 7 |

### `src/plan/settings.rs`

| line | test | disposition |
|--:|---|---|
| 477 | `compiler_inputs_are_not_mislabeled_as_verbosity` | returned at S2 by S2 task 14 |
| 506 | `classifies_known_flags_and_rejects_unknown_flags` | removed, replaced by D31 |
| 557 | `classifies_known_envs_and_rejects_unknown_envs` | removed, replaced by D49 |

### `src/plan/toml/tests.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `get_str_only_treats_missing_table_keys_as_absent` | removed, replaced by D53 |
| 30 | `parses_toml_1_1_features_and_borrows_unescaped_strings` | removed, replaced by D53 |
| 108 | `rejects_redefinitions_and_invalid_toml_1_1_constructs` | returned at S2 by acceptance case "Malformed Cargo input" |
| 136 | `enforces_limits_and_reuses_arena_capacity` | removed, replaced by D53 |
| 177 | `parses_all_scalar_forms_datetimes_quoted_keys_and_promotions` | removed, replaced by D53 |
| 286 | `rejects_additional_invalid_numbers_dates_escapes_and_headers` | returned at S2 by acceptance case "Malformed Cargo input" |

### `src/wire.rs`

| line | test | disposition |
|--:|---|---|
| 562 | `scalar_and_slice_round_trip_borrows_input_memory` | removed, replaced by D51 |
| 612 | `rejects_invalid_bool_truncation_overflow_utf8_and_trailing_bytes` | returned at S2 by S2 task 31 |
| 653 | `stream_framing_handles_eof_reuses_scratch_and_enforces_limit` | returned at S4 by acceptance case "Editor work limits" |

### `tests/checked_execution.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `checked_execution` | removed, replaced by owner decision 2 |

### `tests/edit_cost.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `edit_cost` | removed, replaced by owner decision 2 |

### `tests/overlay_isolation.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `overlay_isolation` | removed, replaced by owner decision 2 |

### `tests/private_edit.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `private_edit` | removed, replaced by owner decision 2 |

### `tests/warm_completion.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `warm_completion` | removed, replaced by owner decision 2 |

## Supplement: `origin/main` 2d2e41d

The kept files are unchanged. The files that changed keep their labels: `.github/workflows/check.yml`, `Cargo.lock`, `Cargo.toml`, `scripts/check` are rewrite; every other changed file is delete.

One present check is new: `cargo build --locked --offline --workspace --bins --all-features` in `scripts/check` maps to `S0 row test`.

### Added files

| path | label |
|---|---|
| `adapters/rustc-1-100/src/mir_passes/observe.rs` | delete |
| `adapters/rustc-1-100/tests/observation_channel.rs` | delete |
| `models/lsp_lifecycle.cfg` | delete |
| `models/lsp_lifecycle.tla` | delete |
| `src/execution/coordinator.rs` | delete |
| `src/execution/dag.rs` | delete |
| `src/execution/editor.rs` | delete |
| `src/execution/generator.rs` | delete |
| `src/execution/inputs.rs` | delete |
| `src/execution/json_out.rs` | delete |
| `src/execution/permit.rs` | delete |
| `src/execution/policy.rs` | delete |
| `src/execution/projection.rs` | delete |
| `src/execution/relink.rs` | delete |
| `src/execution/stored.rs` | delete |
| `src/execution/test_runner.rs` | delete |
| `src/execution/tests.rs` | delete |
| `src/execution/tests/coordinator_cases.rs` | delete |
| `src/execution/tests/inputs_cases.rs` | delete |
| `src/execution/tests/policy_cases.rs` | delete |
| `src/execution/tests/runner_cases.rs` | delete |
| `src/execution/tests/scheduler_cases.rs` | delete |
| `src/execution/tests/store_cases.rs` | delete |
| `src/lsp/attacks.rs` | delete |
| `src/lsp/client_cases.rs` | delete |
| `src/lsp/external.rs` | delete |
| `src/lsp/json_view.rs` | delete |
| `src/lsp/lifecycle.rs` | delete |
| `src/lsp/protocol.rs` | delete |
| `src/lsp/responses.rs` | delete |
| `src/lsp/session.rs` | delete |
| `src/lsp/session_cases.rs` | delete |
| `src/lsp/workers.rs` | delete |
| `src/lsp/workers_cases.rs` | delete |
| `src/syntax/line_index.rs` | delete |
| `src/syntax/tests.rs` | delete |

## Added tests

### `adapters/rustc-1-100/src/main.rs`

| line | test | disposition |
|--:|---|---|
| 157 | `observation_rejects_protocol_stdout_before_isolation` | removed, replaced by D2 |

### `adapters/rustc-1-100/src/mir_passes/tests.rs`

| line | test | disposition |
|--:|---|---|
| 18 | `observation_rejects_redirected_stdio_and_non_regular_descriptors` | removed, replaced by D2 |

### `adapters/rustc-1-100/src/overlay/semantic/tests.rs`

| line | test | disposition |
|--:|---|---|
| 34 | `diagnostics_apply_cargo_lints_and_check_cfg_to_the_same_overlay` | returned at S4 by acceptance case "Final checks after editor recovery" |
| 73 | `compiler_environment_is_pinned_to_the_worker_without_exposing_values` | returned at S2 by acceptance case "Secret sentinel" |
| 94 | `interactive_expansion_caps_user_limits_without_publishing_a_rust_error` | returned at S6 by S6 task 13 |
| 125 | `actions_include_actual_closed_text_and_binary_reads_with_rustc_suggestions` | returned at S4 by acceptance case "Closed dependency change" |

### `adapters/rustc-1-100/src/overlay/tests.rs`

| line | test | disposition |
|--:|---|---|
| 50 | `syntax_stops_after_128_delimiters_without_counting_literals` | returned at S5 by acceptance case "Recovery" |
| 89 | `overlay_rejects_unsafe_diagnostic_and_private_options` | returned at S4 by S4 task 5 |
| 117 | `overlay_accepts_only_inline_semantic_codegen_options` | removed, replaced by D12 |
| 198 | `references_follow_test_cfg_and_the_last_debug_assertion_setting` | returned at S6 by acceptance case "Definition path parity" |
| 1297 | `rename_evidence_pins_symlinked_overlay_destination` | returned at S4 by S4 task 1 |
| 1356 | `rename_evidence_pins_path_attribute_overlay_destination` | returned at S4 by S4 task 1 |

### `adapters/rustc-1-100/tests/observation_channel.rs`

| line | test | disposition |
|--:|---|---|
| 202 | `dev_policy_compile_emits_every_pass_dispatch_and_one_config` | removed, replaced by D2 |
| 249 | `worker_dispatches_only_for_dependency_paths_backed_by_externs` | removed, replaced by D2 |
| 330 | `single_pass_mask_records_only_that_pass_letter` | removed, replaced by D2 |
| 352 | `reference_route_records_override_absent_and_no_pass_records` | removed, replaced by D2 |
| 394 | `config_reports_the_route_left_after_resolve_fallback` | removed, replaced by D2 |
| 412 | `project_environment_cannot_select_the_observation_sink` | removed, replaced by D2 |
| 446 | `real_dev_and_test_entries_follow_each_single_pass_omission` | removed, replaced by D2 |
| 481 | `one_block_body_skips_bounds_pass_entry_and_result` | removed, replaced by D2 |
| 509 | `release_config_and_resolved_session_share_compiled_input_identity` | removed, replaced by D2 |

### `src/codegen_policy/worker_tests.rs`

| line | test | disposition |
|--:|---|---|
| 526 | `direct_compilation_receives_the_callers_group_interrupts` | returned at S2 by acceptance case "No process outlives its command" |
| 553 | `cancelling_expansion_reaps_only_the_blocked_compiler_and_stops_its_child` | returned at S2 by acceptance case "No process outlives its command" |

### `src/execution/editor.rs`

| line | test | disposition |
|--:|---|---|
| 1764 | `complete_queries_refuse_library_uses_in_binary_and_integration_targets` | returned at S4 by S4 task 4 |
| 1790 | `complete_queries_include_dependents_outside_default_members` | returned at S4 by S4 task 4 |
| 1818 | `complete_queries_include_unit_tests_but_refuse_conflicting_panic_modes` | returned at S4 by S4 task 4 |
| 1848 | `editor_compiles_callers_selected_by_profile_and_rustflag_overrides` | returned at S9 by acceptance case "Configuration facts are equal" |
| 1887 | `child_uses_the_members_crate_root_edition_and_default_feature_closure` | returned at S4 by S4 task 4 |
| 1920 | `harness_and_custom_test_targets_enable_test_cfg_without_replacing_custom_main` | returned at S4 by S4 task 4 |
| 1941 | `missing_generated_cfg_or_metadata_never_becomes_a_standalone_edit` | returned at S4 by acceptance case "Incomplete rename" |
| 1964 | `configured_cfg_selects_modules_without_invoking_a_workspace_tool` | returned at S4 by S4 task 4 |
| 1987 | `actions_carry_per_owner_environments_and_test_profile_variants` | returned at S2 by acceptance case "Compiler argument agreement" |
| 2029 | `standalone_library_keeps_its_root_for_sibling_queries` | returned at S6 by acceptance case "Definition path parity" |

### `src/execution/json_out.rs`

| line | test | disposition |
|--:|---|---|
| 122 | `control_characters_use_short_or_hex_escapes` | returned at S0 by acceptance case "Receipt bytes are canonical" |
| 163 | `quote_and_backslash_are_escaped` | returned at S0 by acceptance case "Receipt bytes are canonical" |
| 169 | `non_ascii_text_passes_through_unescaped` | returned at S0 by acceptance case "Receipt bytes are canonical" |
| 174 | `object_keeps_insertion_order_and_encodes_each_kind` | removed, replaced by D53 |
| 190 | `empty_array_and_object_encode_without_separators` | returned at S0 by acceptance case "Receipt bytes are canonical" |
| 196 | `object_keys_are_escaped` | returned at S0 by acceptance case "Receipt bytes are canonical" |

### `src/execution/stored.rs`

| line | test | disposition |
|--:|---|---|
| 409 | `storage_controls_cannot_validate_a_previously_leaked_compiler_value` | removed, replaced by D11 |
| 523 | `leased_rlib_names_survive_reader_contention_only_for_the_same_generation` | returned at S2 by acceptance case "Leased record survives" |

### `src/execution/test_runner.rs`

| line | test | disposition |
|--:|---|---|
| 1135 | `workspace_runner_uses_config_base_but_runs_in_member_directory` | returned at S2 by S2 task 19 |
| 1185 | `run_reports_each_exit_and_signal_without_changing_program_output` | returned at S2 by acceptance case "Command agreement" |
| 1260 | `runner_failure_records_child_status_separately` | returned at S2 by acceptance case "Receipt replay" |
| 1318 | `direct_launch_keeps_the_selected_file_and_name_after_replacement` | returned at S2 by test `direct_launch_keeps_the_selected_file_and_name_after_replacement` |
| 1348 | `runner_path_retries_view_name_and_exposes_prefix_siblings` | returned at S2 by test `runner_path_retries_view_name_and_exposes_prefix_siblings` |
| 1402 | `runner_path_drop_preserves_runner_created_entries` | returned at S2 by test `runner_path_drop_preserves_runner_created_entries` |
| 1438 | `binary_test_candidate_without_newline_keeps_retained_evidence_bounded` | returned at S2 by test `binary_test_candidate_without_newline_keeps_retained_evidence_bounded` |
| 1462 | `test_evidence_ignores_incomplete_or_invalid_libtest_status` | returned at S2 by acceptance case "Test verdict agreement" |
| 1482 | `test_evidence_aggregate_names_stay_bounded_across_many_complete_lines` | returned at S2 by test `test_evidence_aggregate_names_stay_bounded_across_many_complete_lines` |
| 1546 | `runner_path_with_many_siblings_keeps_fixture_fd_count_bounded` | returned at S2 by test `runner_path_with_many_siblings_keeps_fixture_fd_count_bounded` |
| 1607 | `runner_path_reaches_pinned_executable_after_parent_moves_before_view` | returned at S2 by test `runner_path_reaches_pinned_executable_after_parent_moves_before_view` |
| 1628 | `overlong_valid_libtest_name_marks_truncated_and_keeps_following_evidence` | returned at S2 by test `overlong_valid_libtest_name_marks_truncated_and_keeps_following_evidence` |
| 1677 | `runner_path_resolves_sibling_link_through_symlinked_directory` | returned at S2 by test `runner_path_resolves_sibling_link_through_symlinked_directory` |

### `src/execution/tests.rs`

| line | test | disposition |
|--:|---|---|
| 277 | `private_edit_relinks_without_recompiling_consumers_and_auto_trait_changes_recheck` | returned at S9 by acceptance case "A body edit stops at the unit edge" |
| 321 | `changed_generator_input_or_missing_generated_file_invalidates_but_noise_does_not` | returned at S2 by acceptance case "Declared input change" |
| 353 | `tests_are_isolated_repeated_and_distinguish_build_only_empty_ignored_and_doc_failure` | returned at S2 by acceptance case "Invariant matrix" |
| 383 | `cancelling_one_subscriber_never_cancels_the_shared_generator` | returned at S4 by acceptance case "Independent cancellation" |
| 445 | `a_one_slot_runner_can_check_another_workspace_without_freeing_its_slot` | returned at S2 by test `a_one_slot_runner_can_check_another_workspace_without_freeing_its_slot` |
| 519 | `memory_pressure_never_deadlocks_or_oversubscribes_the_cpu_limit` | removed, replaced by D16 |
| 539 | `cancelled_waiter_leaves_the_queue_before_the_holder_exits` | returned at S4 by acceptance case "One-slot editor" |
| 592 | `opportunistic_admission_cannot_pass_a_live_fifo_ticket` | removed, replaced by D16 |
| 617 | `failed_admission_removes_its_wait_ticket_before_returning` | returned at S2 by S2 task 15 |
| 646 | `coordinator_admission_tracks_only_live_subscribers` | returned at S2 by acceptance case "Two coordinators share slots" |
| 665 | `saturated_fifo_drains_before_admitting_and_overlaps_on_memory_recovery` | removed, replaced by D16 |
| 1230 | `terminated_coordinator_does_not_leave_blocked_generator_for_the_next_one_slot_request` | returned at S2 by acceptance case "Grandchild after coordinator kill" |
| 1289 | `killing_coordinator_cancels_generator_in_borrowed_nested_workspace` | returned at S2 by acceptance case "No process outlives its command" |
| 1386 | `killing_build_script_supervisor_removes_owned_generator_before_failure_returns` | returned at S2 by acceptance case "No process outlives its command" |
| 1477 | `killing_coordinator_stops_detached_generator_in_its_own_process_group` | returned at S2 by acceptance case "Grandchild after coordinator kill" |

### `src/execution/tests/coordinator_cases.rs`

| line | test | disposition |
|--:|---|---|
| 588 | `editor_external_check_disconnect_preserves_terminal_saved_check` | returned at S4 by acceptance case "Independent cancellation" |
| 646 | `coordinator_process_exits_and_removes_socket_and_lock_after_last_client` | removed, replaced by D16 |
| 680 | `coordinator_waits_past_old_idle_window_for_first_client_and_completes_check` | removed, replaced by D16 |
| 714 | `isolated_public_client_saved_check_preserves_result_and_disk_identity` | removed, replaced by D16 |
| 1410 | `retained_cli_and_editor_driver_ports_run_under_frozen_offline_invocation` | returned at S4 by acceptance case "Proxy transparency" |
| 1535 | `cli_matches_reference_cargo_on_saved_requests_and_side_effects` | returned at S2 by acceptance case "Command agreement" |
| 1588 | `workspace_explanation_file_does_not_split_a_saved_check` | removed, replaced by D16 |
| 1642 | `coordinated_check_warns_on_manifest_write_failure_without_corrupting_json` | returned at S2 by acceptance case "Mandatory bundle" |
| 1729 | `oversized_failed_script_output_is_delivered_without_replay` | returned at S2 by acceptance case "Retry by class" |
| 1781 | `editor_result_reassembles_chunked_output_frames` | removed, replaced by D16 |
| 1955 | `editor_result_rejects_chunked_output_over_external_frame_budget` | removed, replaced by D16 |
| 1997 | `editor_result_accepts_chunked_output_at_external_frame_budget` | removed, replaced by D16 |
| 2029 | `cli_result_preserves_chunked_output_beyond_editor_frame_budget` | removed, replaced by D16 |
| 2050 | `editor_result_rejects_output_accumulated_by_prior_cli_poll` | removed, replaced by D16 |
| 2090 | `editor_result_rejects_mixed_output_over_external_frame_budget` | removed, replaced by D16 |
| 2120 | `editor_result_accepts_inline_output_at_external_frame_budget` | removed, replaced by D16 |
| 2184 | `oversized_successful_aggregate_output_is_delivered_without_replay` | removed, replaced by D16 |
| 2243 | `coordinated_check_preserves_raw_generator_stderr_only_for_the_terminal` | removed, replaced by D16 |
| 2307 | `json_check_shares_saved_work_without_sending_artifacts_to_the_editor` | removed, replaced by D16 |
| 2387 | `joined_limits_follow_live_sockets_and_editor_receives_compiler_diagnostics` | removed, replaced by D16 |
| 2459 | `public_subscriptions_identify_the_planned_implicit_member_roots` | returned at S2 by S2 task 9 |
| 2504 | `implicit_member_check_does_not_run_the_healthy_workspace_root` | returned at S2 by S2 task 20 |
| 2537 | `differing_inherited_build_environment_is_rejected_before_subscription` | removed, replaced by D16 |
| 2565 | `incomplete_clients_cannot_exhaust_unbounded_coordinator_threads` | removed, replaced by D16 |
| 2591 | `unread_large_diagnostics_do_not_pin_coordinator_leadership` | removed, replaced by D16 |
| 2624 | `stalled_receiver_loses_chunked_message_transfer_slot` | removed, replaced by D16 |
| 2667 | `slow_active_receiver_completes_oversized_stderr_without_replay` | removed, replaced by D16 |
| 2744 | `active_job_joins_only_matching_storage_policy_kind` | removed, replaced by D16 |
| 2838 | `new_lock_owner_does_not_rebind_a_live_coordinator_socket` | removed, replaced by D16 |
| 2865 | `coordinator_cleanup_preserves_replaced_lock_path` | removed, replaced by D16 |
| 2959 | `coordinator_cleanup_preserves_replacement_socket` | removed, replaced by D16 |
| 3016 | `claim_lock_reclaims_released_lock_before_socket_bind` | removed, replaced by D16 |
| 3059 | `idle_exit_serves_queued_connection_before_closing_listener` | removed, replaced by D16 |
| 3123 | `client_retries_after_pre_response_eof` | removed, replaced by D16 |
| 3165 | `probe_connection_does_not_expire_idle_window_before_subscription` | removed, replaced by D16 |
| 3198 | `last_disconnect_reaps_a_blocked_generator_and_releases_the_coordinator` | returned at S2 by acceptance case "No process outlives its command" |
| 3255 | `last_disconnect_reaps_blocked_macro_expansion_and_allows_the_next_check` | returned at S2 by acceptance case "No process outlives its command" |
| 3337 | `cancel_unblocks_poll_result_without_waiting_for_timeout` | removed, replaced by D16 |
| 3402 | `poll_result_timeout_preserves_partial_response_frame` | removed, replaced by D16 |
| 3474 | `coordinator_detached_from_editor_worker_process_group_survives_worker_kill` | removed, replaced by D16 |
| 3527 | `isolated_public_client_workspace_fixture_preserves_member_result` | returned at S2 by acceptance case "Command agreement" |
| 3828 | `subscription_wire_blocked_stderr_worker` | removed, replaced by D16 |
| 3931 | `poll_result_deadline_bounds_blocked_stderr_streamed_messages` | removed, replaced by D16 |
| 3938 | `poll_result_deadline_bounds_blocked_stderr_inline_messages` | removed, replaced by D16 |
| 3945 | `wait_terminal_delivers_inline_and_streamed_messages_to_stderr` | removed, replaced by D16 |
| 3963 | `poll_editor_result_rejects_missing_terminal_message_length` | removed, replaced by D16 |
| 3988 | `poll_editor_result_rejects_bad_explanation_tail` | removed, replaced by D16 |
| 4018 | `poll_editor_result_accepts_valid_inline_and_streamed_output` | removed, replaced by D16 |
| 4071 | `poll_result_duration_max_delivers_ready_valid_frame` | removed, replaced by D16 |

### `src/execution/tests/inputs_cases.rs`

| line | test | disposition |
|--:|---|---|
| 9 | `cargo_target_and_build_directories_both_supply_the_executable_with_target_first` | removed, replaced by D24 |
| 27 | `split_build_directory_supplies_the_executable_when_no_target_directory_is_set` | removed, replaced by D24 |
| 43 | `transport_only_environment_never_changes_the_saved_key` | returned at S2 by S2 task 14 |
| 62 | `build_relevant_environment_changes_the_saved_key` | returned at S2 by S2 task 14 |
| 77 | `child_env_cannot_mask_planner_flags_in_saved_checks` | returned at S2 by S2 task 14 |
| 111 | `child_rustflags_default_cannot_hide_planner_fallback_to_build_flags` | returned at S2 by S2 task 14 |
| 132 | `forced_child_env_cannot_mask_planner_codegen_policy` | removed, replaced by D2 |
| 159 | `saved_checks_bind_compiler_num_jobs_even_with_a_build_script` | returned at S2 by S2 task 14 |
| 185 | `saved_key_tracks_effective_env_reads_but_not_job_or_terminal_controls` | returned at S2 by acceptance case "Macro reads a variable" |
| 213 | `script_free_saved_checks_bind_compiler_visible_terminal_values` | returned at S2 by S2 task 14 |
| 237 | `saved_key_binds_presentation_inputs_when_compiler_macros_read_them` | returned at S2 by S2 task 14 |
| 260 | `script_keys_bind_effective_num_jobs_and_inherited_terminal` | removed, replaced by D49 |
| 285 | `saved_key_tracks_external_cargo_home_and_included_flags` | returned at S2 by S2 task 14 |
| 316 | `execution_controls_do_not_split_the_saved_configuration` | returned at S2 by S2 task 14 |
| 332 | `cargo_jobs_limit_is_validated_only_when_not_overridden_by_cli` | returned at S2 by acceptance case "Unequal limits" |
| 356 | `member_jobs_override_includes_and_workspace_until_environment_or_cli_wins` | returned at S2 by S2 task 7 |
| 398 | `inline_and_separate_flag_values_parse_identically` | returned at S2 by S2 task 20 |
| 410 | `unsupported_message_format_is_rejected_before_planning` | returned at S1 by S1 task 16 |
| 461 | `cli_check_and_editor_save_share_the_saved_work_key` | removed, replaced by D16 |
| 512 | `nested_workspace_member_resolves_to_owning_workspace_root` | returned at S2 by acceptance case "Package metadata agreement" |
| 552 | `saved_key_distinguishes_root_from_member_and_agrees_on_manifest_spelling` | removed, replaced by D16 |
| 587 | `member_relative_output_directories_do_not_change_saved_inputs` | returned at S2 by S2 task 39 |
| 621 | `run_uses_the_unix_linker_unless_the_exact_target_overrides_it` | returned at S2 by S2 task 7 |
| 655 | `build_script_sees_configured_linker_as_rustc_linker_not_encoded_flags` | returned at S2 by acceptance case "Build-script agreement" |
| 680 | `conditional_linker_conflict_waits_for_effective_cfg_from_rustflags` | returned at S2 by S2 task 7 |
| 707 | `configured_linker_reaches_build_script_run_without_compile_time_env` | returned at S2 by acceptance case "Build-script agreement" |
| 739 | `build_rustflags_seed_cfg_before_conditional_linker_selection` | returned at S2 by S2 task 7 |
| 773 | `member_invocation_uses_local_cfg_flags_and_relative_output_directories` | returned at S2 by S2 task 7 |
| 821 | `sibling_path_libraries_are_planned_and_snapshotted_but_not_selected` | returned at S2 by acceptance case "Sibling path dependency" |
| 886 | `workspace_filter_includes_both_root_package_and_child` | returned at S2 by S2 task 9 |
| 914 | `only_an_actual_workspace_selects_path_dependency_tests` | returned at S2 by S2 task 9 |
| 958 | `excluded_path_dependencies_are_built_but_never_selected_for_tests` | returned at S2 by S2 task 9 |
| 1028 | `root_package_inherits_only_referenced_excluded_paths` | returned at S2 by acceptance case "Package metadata agreement" |
| 1064 | `unselected_dependency_members_are_excluded_from_planned_roots` | returned at S2 by S2 task 9 |
| 1114 | `separate_target_directories_produce_distinct_planned_output_roots` | returned at S2 by S2 task 20 |
| 1138 | `split_output_roots_are_excluded_from_snapshots_but_source_edits_are_not` | returned at S2 by S2 task 39 |
| 1167 | `cli_runs_generated_bytes_from_build_dir_and_places_binary_in_target_dir` | returned at S2 by S2 task 7 |
| 1210 | `templated_build_dir_and_default_target_directory_supply_the_executable` | removed, replaced by D24 |
| 1228 | `planned_roots_match_selected_package_and_targets` | returned at S2 by S2 task 9 |
| 1286 | `root_library_outputs_are_materialized_at_expected_target_paths` | returned at S2 by S2 task 43 |
| 1316 | `explain_flags_parse_in_separate_and_inline_spellings` | removed, replaced by owner decision 4 |
| 1337 | `explain_presentation_flags_never_change_the_saved_key` | removed, replaced by owner decision 4 |
| 1374 | `excluded_nested_package_is_not_a_member_and_resolves_as_own_workspace` | returned at S2 by acceptance case "Package metadata agreement" |
| 1423 | `glob_members_and_excludes_control_selection_and_workspace_root` | returned at S2 by acceptance case "Package metadata agreement" |
| 1466 | `grants_at_the_owning_workspace_root_are_accepted_and_normalized` | removed, replaced by D49 |
| 1506 | `narrow_member_grant_is_refused_for_other_members` | removed, replaced by D49 |
| 1550 | `source_directories_named_target_are_walked_and_only_the_build_directory_is_skipped` | returned at S2 by S2 task 39 |
| 1575 | `build_script_cfg_includes_rustflags_cfg_entries` | returned at S2 by acceptance case "Build-script agreement" |
| 1586 | `configured_cross_target_cannot_fall_back_to_native_planning` | returned at S2 by S2 task 21 |
| 1616 | `unsupported_cargo_build_environment_is_rejected_not_ignored` | returned at S2 by S2 task 21 |
| 1641 | `explicit_workspace_cannot_redirect_an_unlisted_package_to_the_root` | returned at S2 by S2 task 7 |
| 1675 | `nearest_workspace_that_does_not_list_the_package_is_an_error` | returned at S2 by S2 task 7 |
| 1699 | `config_env_ignores_other_tables_and_honors_force_and_relative` | returned at S2 by S2 task 7 |
| 1749 | `host_cfg_rustflags_worker` | returned at S2 by S2 task 7 |
| 1794 | `host_cfg_receives_config_build_and_target_rustflags` | returned at S2 by S2 task 7 |
| 1804 | `matched_platform_flags_override_build_flags_in_generator_cfg` | returned at S2 by S2 task 7 |
| 1812 | `env_rustflags_win_over_config_rustflags` | returned at S2 by S2 task 7 |
| 1832 | `chained_cfg_keeps_second_pass_flags_and_uses_final_cfg_for_linker_and_deps` | returned at S2 by S2 task 7 |
| 1856 | `chained_cfg_flags_worker` | returned at S2 by S2 task 7 |
| 1942 | `target_dir_snapshot_worker` | returned at S2 by S2 task 39 |
| 2015 | `config_build_target_dir_inside_workspace_is_excluded_from_snapshot` | returned at S2 by S2 task 39 |
| 2027 | `cargo_target_dir_inside_workspace_is_excluded_from_snapshot` | returned at S2 by S2 task 39 |
| 2035 | `policy_log_environment_never_changes_the_saved_key` | removed, replaced by D11 |
| 2055 | `forced_child_rustc_cannot_mask_inherited_planner_rustc` | removed, replaced by D8 |
| 2097 | `non_utf8_encoded_rustflags_with_cfg_are_rejected_not_dropped` | returned at S2 by S2 task 7 |

### `src/execution/tests/policy_cases.rs`

| line | test | disposition |
|--:|---|---|
| 51 | `admission_scope_binds_the_trusted_grant_root` | removed, replaced by D11 |
| 68 | `admission_scope_binds_the_effective_configuration` | removed, replaced by D11 |
| 91 | `presentation_changes_keep_the_same_demand_window` | removed, replaced by D11 |
| 114 | `unused_hits_and_invalidations_cannot_start_or_credit_a_window` | removed, replaced by D11 |
| 138 | `expiry_counts_distinct_scope_builds_and_credits_the_hundredth` | removed, replaced by D11 |
| 162 | `completed_build_replaces_only_the_changed_units_identity` | removed, replaced by D11 |
| 207 | `admission_requires_eight_profitable_samples_even_with_a_lower_ledger_threshold` | removed, replaced by D11 |
| 241 | `reopened_admissions_credit_distinct_builds_but_not_a_shared_completion` | removed, replaced by D11 |
| 287 | `admission_recovers_the_pending_eighth_sample_exactly_once` | removed, replaced by D11 |
| 325 | `window_finalization_is_not_repeated_after_a_crash_before_window_save` | removed, replaced by D11 |
| 354 | `bounded_trace_resumes_across_reopens_and_rechecks_intervening_publications` | returned at S2 by S2 task 12 |
| 405 | `released_predecessor_witness_keeps_core_blob_sweeping_available` | returned at S2 by S2 task 12 |
| 427 | `quarantine_releases_only_idle_unreferenced_witnesses_and_preserves_evidence` | returned at S2 by S2 task 12 |
| 477 | `unfinished_enrichment_keeps_the_released_digest_witness` | removed, replaced by D11 |
| 494 | `reclaim_tolerates_lease_entries_that_are_directories` | returned at S2 by S2 task 12 |
| 507 | `reclaim_keeps_blobs_protected_by_enrichment_journals` | removed, replaced by D11 |
| 525 | `frozen_demand_log_does_not_mix_an_eighth_sample_with_fixed_fallback` | removed, replaced by D11 |
| 587 | `real_queue_ranks_frozen_net_cpu_by_incremental_bytes_in_both_orders` | removed, replaced by D11 |
| 629 | `completed_request_reclaims_one_slice_and_resumes_inside_a_single_shard` | returned at S2 by S2 task 12 |
| 659 | `unseeded_omitted_links_collect_eight_calibrated_samples` | removed, replaced by D11 |
| 694 | `calibration_discounts_only_verified_shared_allocations_and_preserves_omission` | removed, replaced by D11 |
| 824 | `policy_174_logs_omit_then_admit_with_prior_counts` | removed, replaced by D11 |
| 872 | `policy_33_logs_fixed_omission` | removed, replaced by D11 |
| 904 | `uncacheable_replacement_closes_the_window_before_the_same_projection_returns` | removed, replaced by D11 |
| 944 | `policy_173_logs_fallback_then_sample_backed_admission` | removed, replaced by D11 |
| 1000 | `unsupported_policy_is_refused_with_one_record` | removed, replaced by D11 |
| 1028 | `unset_policy_log_writes_no_file` | removed, replaced by D11 |

### `src/execution/tests/runner_cases.rs`

| line | test | disposition |
|--:|---|---|
| 26 | `selected_test_targets_keep_their_harness_and_rerun_side_effects` | returned at S2 by acceptance case "Invariant matrix" |
| 102 | `completion_records_distinguish_build_only_empty_cancelled_and_failed_tests` | returned at S2 by acceptance case "Test verdict agreement" |
| 156 | `configured_runner_wraps_selected_tests_and_preserves_custom_harness_status` | returned at S2 by S2 task 19 |
| 454 | `paused_wrapper_executes_original_harness_after_rebuild` | returned at S2 by test `paused_wrapper_executes_original_harness_after_rebuild` |
| 526 | `wrapper_banner_before_zero_tests_records_test_empty` | returned at S2 by acceptance case "Test verdict agreement" |
| 568 | `cfg_runner_respects_overrides_and_rejects_ambiguous_matches` | returned at S2 by S2 task 19 |
| 614 | `runner_executes_selected_binary_after_public_path_replacement` | returned at S2 by test `runner_executes_selected_binary_after_public_path_replacement` |
| 656 | `custom_harness_streams_raw_output_before_reading_acknowledgement` | returned at S2 by S2 task 19 |
| 829 | `runner_reports_exit_while_descendant_holds_stdout` | returned at S2 by S2 task 16 |
| 834 | `runner_reports_signal_while_descendant_holds_stdout` | returned at S2 by S2 task 16 |
| 977 | `stalled_stdout_releases_single_slot_at_harness_exit` | returned at S2 by S2 task 16 |
| 1057 | `runner_environment_configuration_wraps_selected_tests` | returned at S2 by S2 task 19 |
| 1103 | `run_program_uses_invocation_directory_as_working_directory` | returned at S2 by S2 task 20 |
| 1144 | `env_only_rerun_directive_ignores_unrelated_package_files` | returned at S2 by acceptance case "Declared input change" |
| 1167 | `single_slot_run_can_check_its_own_workspace` | returned at S2 by test `single_slot_run_can_check_its_own_workspace` |
| 1216 | `non_exec_cfg_runner_preserves_single_slot_check` | returned at S2 by test `non_exec_cfg_runner_preserves_single_slot_check` |
| 1221 | `two_non_exec_wrappers_preserve_single_slot_check` | returned at S2 by test `two_non_exec_wrappers_preserve_single_slot_check` |
| 1232 | `wrapped_run_finds_adjacent_file_next_to_program` | returned at S2 by S2 task 19 |
| 1274 | `run_and_test_children_observe_a_locked_parent_permit` | returned at S2 by S2 task 15 |
| 1334 | `configured_rustflags_apply_to_library_but_not_doctests` | returned at S2 by S2 task 26 |
| 1370 | `doctests_receive_rustdocflags_not_rustflags` | returned at S2 by S2 task 26 |
| 1401 | `building_two_binaries_shares_one_reclamation_budget` | returned at S2 by S2 task 12 |
| 1434 | `linker_bookkeeping_names_remain_runnable_after_build_and_reuse` | returned at S2 by S2 task 43 |
| 1473 | `cached_link_uses_restored_objects_after_target_move` | returned at S2 by acceptance case "Warm equals clean" |
| 1514 | `cached_link_resolves_current_path_and_keeps_json_clean` | returned at S2 by acceptance case "Message stream agreement" |
| 1589 | `replacing_an_external_object_relinks_without_recompiling_rust` | returned at S2 by test `replacing_an_external_object_relinks_without_recompiling_rust` |
| 1651 | `explicit_linker_override_relinks_through_recorded_linker` | returned at S1 by S1 task 8 |
| 1664 | `configured_target_linker_is_used_for_every_link` | returned at S1 by S1 task 8 |
| 1707 | `json_stream_ends_with_build_finished_success_status` | returned at S2 by acceptance case "Message stream agreement" |
| 1739 | `runner_config_is_read_from_invocation_directory` | returned at S2 by S2 task 7 |
| 1772 | `rustdoc_flags_come_from_cargo_config_when_env_is_unset` | returned at S2 by S2 task 26 |
| 1798 | `target_rustdocflags_take_precedence_over_build_rustdocflags` | returned at S2 by S2 task 26 |
| 1965 | `run_execution_bytes_count_new_product_once_despite_hard_link` | returned at S2 by acceptance case "Causal explanation" |
| 1980 | `test_execution_bytes_count_new_product_once_despite_hard_link` | returned at S2 by acceptance case "Causal explanation" |

### `src/execution/tests/scheduler_cases.rs`

| line | test | disposition |
|--:|---|---|
| 182 | `permit_directory_is_owner_only_and_under_tmp` | returned at S2 by S2 task 15 |
| 205 | `fifo_admits_oldest_waiter_and_prunes_abandoned_tickets` | returned at S2 by acceptance case "Waiter death" |
| 268 | `live_limit_drop_blocks_entry_until_drain_and_restored_limit_overlaps` | removed, replaced by D16 |
| 338 | `memory_pressure_reduces_capacity_and_restoration_allows_overlap` | removed, replaced by D16 |
| 548 | `warm_cli_run_executes_dag_without_cargo_subprocess` | returned at S2 by S2 task 20 |
| 619 | `bounded_dag_workers_never_exceed_live_memory_pressure_limit` | removed, replaced by D16 |
| 635 | `root_library_outputs_are_materialized_at_expected_target_paths` | returned at S2 by S2 task 43 |
| 666 | `mixed_library_build_reports_and_restores_each_requested_output` | returned at S2 by S2 task 43 |
| 724 | `dead_waiting_ticket_is_reaped_and_next_waiter_advances` | returned at S2 by acceptance case "Waiter death" |
| 757 | `link_demand_reads_recomputes_and_publishes_optional_symbol_projection` | removed, replaced by D11 |
| 784 | `projection_policy_and_permit_interfaces_stay_pinned` | removed, replaced by D11 |
| 813 | `a_scriptless_check_only_reuses_the_same_trust_grant` | removed, replaced by D49 |
| 855 | `a_post_analysis_abi_fallback_is_published_as_reference` | removed, replaced by D2 |
| 872 | `a_changed_library_is_not_a_cause_for_a_cold_binary` | returned at S2 by acceptance case "Causal explanation" |
| 912 | `a_cold_link_includes_the_configured_linkers_wait` | returned at S1 by S1 task 16 |
| 953 | `build_script_child_environment_omits_storage_policy_control` | removed, replaced by D11 |
| 1033 | `cargo_json_build_emits_fresh_and_materialized_executable_artifact` | returned at S2 by acceptance case "Message stream agreement" |
| 1112 | `cargo_json_build_reports_compiler_diagnostic_code_with_exit_101` | returned at S2 by acceptance case "Message stream agreement" |
| 1213 | `json_run_flushes_records_before_child_and_replays_warning_spans` | returned at S2 by acceptance case "Message stream agreement" |
| 1290 | `cargo_json_build_reports_executable_and_error_code_in_one_stream` | returned at S2 by acceptance case "Message stream agreement" |
| 1368 | `explain_file_without_explain_keeps_stdout_free_of_explanations` | returned at S2 by acceptance case "Message stream agreement" |
| 1413 | `explain_streams_keep_human_machine_and_file_records_separate` | returned at S2 by acceptance case "Causal explanation" |
| 1510 | `explain_reports_real_changed_cause_in_machine_and_human_streams` | returned at S2 by acceptance case "Causal explanation" |
| 1568 | `explain_full_includes_changed_cause_and_full_change_path` | returned at S2 by acceptance case "Causal explanation" |
| 1606 | `explain_file_refuses_preexisting_path_without_overwriting` | removed, replaced by owner decision 4 |
| 1667 | `first_link_demand_opens_policy_window_and_records_unused_request` | removed, replaced by D11 |
| 1747 | `identical_regenerated_generator_output_republishes_without_self_lease_conflict` | returned at S2 by acceptance case "Repeat publication. Set `CRABINARY_PUBLIC_ENV=CRAB_CASE` for each request" |
| 1787 | `transitive_dependency_build_script_link_directives_reach_final_link` | returned at S2 by acceptance case "Build-script agreement" |
| 1877 | `a_matching_mandatory_winner_is_adopted_while_a_reader_pins_it` | returned at S2 by S2 task 12 |
| 1935 | `projection_publication_yields_to_concurrent_reader_without_failing_build` | removed, replaced by D11 |
| 1967 | `generated_input_reaches_library_and_binary_under_split_roots` | returned at S2 by acceptance case "Causal explanation" |
| 2040 | `recompilation_reports_only_net_allocated_blocks` | returned at S2 by acceptance case "Causal explanation" |
| 2103 | `comparison_generation_remains_pinned_during_adapter_repack` | returned at S2 by S2 task 38 |
| 2163 | `cancelling_a_split_root_wait_does_not_require_the_conflicting_lock_to_drain` | returned at S2 by S2 task 15 |
| 2364 | `queued_rebuild_cannot_replace_the_program_selected_by_run` | returned at S2 by S2 task 20 |
| 2712 | `an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_check` | returned at S2 by test `an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_check` |
| 2721 | `single_slot_run_can_build_its_own_workspace` | returned at S2 by test `single_slot_run_can_build_its_own_workspace` |
| 2771 | `single_slot_test_harness_can_test_no_run_its_own_workspace` | returned at S2 by test `single_slot_test_harness_can_test_no_run_its_own_workspace` |
| 3027 | `single_slot_run_exec_replacing_program_can_test_no_run_its_own_workspace` | returned at S2 by test `single_slot_run_exec_replacing_program_can_test_no_run_its_own_workspace` |
| 3241 | `single_slot_build_script_can_build_an_independent_workspace` | returned at S2 by test `single_slot_build_script_can_build_an_independent_workspace` |
| 3629 | `live_generator_loan_blocks_sibling_until_borrower_departs` | returned at S2 by test `live_generator_loan_blocks_sibling_until_borrower_departs` |
| 4041 | `disconnecting_last_client_after_generator_exit_cancels_the_live_loan` | returned at S2 by acceptance case "No process outlives its command" |
| 4123 | `parent_waits_for_supervision_to_end_gated_generator_after_borrower_death` | returned at S2 by test `parent_waits_for_supervision_to_end_gated_generator_after_borrower_death` |
| 4211 | `an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_build` | returned at S2 by test `an_ordinary_waiter_cannot_lock_out_a_nested_single_slot_build` |
| 4227 | `programs_and_test_harnesses_can_lock_the_completed_build_root` | returned at S2 by S2 task 43 |
| 4256 | `script_error_preserves_compiler_diagnostics_and_failed_json_terminator` | returned at S2 by acceptance case "Build-script agreement" |
| 4321 | `host_links_demand_the_unchanged_build_dependency_projection` | removed, replaced by D11 |
| 4375 | `admitted_projection_survives_reader_until_next_unused_hit` | removed, replaced by D11 |
| 4398 | `waiting_scheduler_thread_does_not_charge_a_sibling_process` | returned at S2 by S2 task 22 |
| 4421 | `second_demand_retries_enrichment_after_reader_release` | removed, replaced by D11 |

### `src/execution/tests/store_cases.rs`

| line | test | disposition |
|--:|---|---|
| 153 | `symbol_projection_produces_sorted_unique_names_from_validated_objects` | removed, replaced by D11 |
| 194 | `projection_key_binds_object_identities_ownership_tool_format_and_trust` | removed, replaced by D11 |
| 271 | `symbol_projection_rejects_unsupported_and_malformed_objects_conservatively` | removed, replaced by D11 |
| 325 | `symbol_projection_resolve_recomputes_omitted_corrupt_and_mismatched_values` | removed, replaced by D11 |
| 372 | `symbol_projection_empty_object_is_stored_empty_not_omitted` | removed, replaced by D11 |
| 398 | `symbol_projection_matches_independent_nm_listing_of_compiled_object` | removed, replaced by D11 |
| 455 | `object_identities_extract_ordered_mandatory_native_objects` | removed, replaced by D11 |
| 928 | `policy_174_reserve_worker` | removed, replaced by D11 |
| 941 | `policy_173_sample_worker` | removed, replaced by D11 |
| 978 | `failed_generator_forwards_stdout_verbatim_without_processing_directives` | returned at S2 by S2 task 10 |
| 1009 | `successful_generator_preserves_raw_stderr_and_distinguishes_directive_errors` | returned at S2 by S2 task 10 |
| 1047 | `storage_controls_are_absent_from_compiled_generators_and_explicit_unit_environment` | removed, replaced by D11 |
| 1099 | `generator_cache_write_failure_warns_without_losing_generated_output` | returned at S2 by acceptance case "Mandatory bundle" |
| 1183 | `generator_never_reuses_output_for_an_input_changed_after_read` | returned at S2 by acceptance case "Mandatory bundle" |
| 1222 | `generator_reports_own_cpu_elapsed_and_unique_blocks_on_success_and_failure` | returned at S2 by S2 task 22 |
| 1307 | `generator_behavior_through_public_cli_preserves_generated_output_and_rerun_rules` | returned at S2 by acceptance case "Declared input change" |
| 1372 | `relink_behavior_through_public_cli_preserves_outputs_and_relinks_private_edits` | returned at S2 by acceptance case "Invariant matrix" |
| 1403 | `private_edit_relinks_only_affected_output_and_records_object_reuse` | returned at S2 by acceptance case "Causal explanation" |
| 1486 | `policy_174_reservations_are_distinct_and_persisted_across_racing_processes` | removed, replaced by D11 |
| 1519 | `policy_173_measures_size_classes_and_scores_eight_completed_samples` | removed, replaced by D11 |
| 1605 | `policy_173_closes_h0_windows_at_window_end` | removed, replaced by D11 |
| 1638 | `policy_173_uses_saved_calibration_and_keeps_sparse_fallback` | removed, replaced by D11 |
| 1707 | `policy_173_windows_and_samples_persist_across_store_reopen` | removed, replaced by D11 |
| 1738 | `policy_173_samples_merge_across_processes_without_lost_updates` | removed, replaced by D11 |
| 1768 | `publication_queue_ranks_by_net_cpu_saved_per_extra_byte_under_contention` | removed, replaced by D11 |
| 1833 | `publication_ranking_charges_only_new_blocks_for_a_preinstalled_shared_block` | removed, replaced by D11 |
| 1884 | `ordinary_reclamation_retains_active_current_and_referenced_outputs` | returned at S2 by S2 task 12 |
| 1922 | `ordinary_reclamation_is_bounded_and_resumes_on_later_requests` | returned at S2 by S2 task 12 |
| 1957 | `package_reads_exclude_both_output_roots_but_not_source_edits` | returned at S2 by S2 task 39 |
| 1991 | `materialize_skips_optional_omitted_entries_and_preserves_mandatory_outputs` | removed, replaced by D11 |
| 2025 | `corrupt_policy_files_recover_to_sparse_fallback_and_rewrite_clean_state` | removed, replaced by D11 |
| 2104 | `policy_observations_old_version_file_is_discarded_and_next_request_recovers_default_state` | removed, replaced by D11 |
| 2142 | `policy_observations_current_version_truncated_file_reports_error_not_reset` | removed, replaced by D11 |
| 2166 | `policy_173_demand_windows_are_scoped_by_observation_scope` | removed, replaced by D11 |
| 2214 | `ordinary_reclamation_preserves_conflict_isolated_artifacts` | removed, replaced by D11 |
| 2272 | `ordinary_reclamation_preserves_rejected_isolated_artifacts` | removed, replaced by D11 |
| 2294 | `ordinary_reclamation_liveness_probes_are_independent_of_candidate_budget` | returned at S2 by S2 task 12 |
| 2326 | `publish_returns_lease_when_source_changes_after_recheck` | returned at S2 by S2 task 41 |
| 2455 | `cdylib_honors_external_pic_object_replaced_at_same_path` | returned at S2 by test `cdylib_honors_external_pic_object_replaced_at_same_path` |
| 2549 | `check_cdylib_fifo_link_arg_is_not_opened` | returned at S2 by S2 task 10 |

### `src/lsp/attacks.rs`

| line | test | disposition |
|--:|---|---|
| 14 | `corrupted_boundaries_never_resynchronize_on_embedded_headers` | returned at S4 by acceptance case "Malformed frame recovery" |
| 41 | `exhaustive_cancel_completion_and_worker_failure_interleavings` | returned at S4 by acceptance case "One reply per request" |
| 113 | `exhaustive_three_ticket_reuse_rejects_old_replies_and_isolates_only_live_failures` | returned at S4 by acceptance case "Cancelled id reuse" |
| 301 | `l6_one_hundred_thousand_events_preserve_documents_and_commit_once` | returned at S4 by acceptance case "Sequence (L6)" |
| 349 | `untrusted_external_execution_and_cross_input_isolation_are_forbidden` | returned at S4 by acceptance case "Quarantine" |
| 365 | `rename_refuses_same_version_reopen_and_changed_closed_file` | returned at S4 by acceptance case "Same-version reopen" |

### `src/lsp/client_cases.rs`

| line | test | disposition |
|--:|---|---|
| 370 | `public_client_publishes_and_clears_syntax_diagnostics_over_stdio` | returned at S4 by acceptance case "Diagnostics mode" |
| 399 | `public_client_pulls_diagnostics_over_stdio` | returned at S4 by acceptance case "Diagnostics mode" |
| 441 | `public_client_sees_overlay_type_errors_and_clears_them_in_both_modes` | returned at S4 by S4 task 5 |
| 518 | `public_client_member_grant_formats_without_checking_the_parent` | removed, replaced by D58 |
| 549 | `public_client_clean_default_check_preserves_excluded_test_diagnostics` | returned at S4 by S4 task 5 |
| 617 | `workspace_symbols_return_to_disk_when_the_last_overlay_closes` | returned at S4 by acceptance case "Proxy transparency" |
| 640 | `public_client_gets_typed_ranges_tokens_hints_and_overlay_symbols` | returned at S4 by acceptance case "Proxy transparency" |
| 713 | `public_client_rejects_empty_json_and_reads_the_pipelined_initialize` | returned at S4 by acceptance case "Malformed frame recovery" |
| 736 | `public_client_handles_framing_errors_and_pipelined_messages_over_stdio` | returned at S4 by acceptance case "Malformed frame recovery" |
| 848 | `public_client_recovers_killed_worker_over_stdio` | returned at S4 by S4 task 3 |
| 892 | `public_client_commits_rename_through_manager_over_stdio` | returned at S4 by acceptance case "Unversioned client edit" |
| 940 | `public_client_reports_incomplete_rename_analysis_over_stdio` | returned at S4 by acceptance case "Incomplete rename" |
| 969 | `public_client_normalizes_dotted_document_uri_against_open_overlay` | returned at S4 by S4 task 2 |
| 1026 | `public_client_omits_rename_capability_without_versioned_edits` | returned at S4 by acceptance case "Unversioned client edit" |
| 1036 | `public_client_exits_one_on_exit_before_shutdown` | returned at S4 by acceptance case "One reply per request" |
| 1118 | `public_client_withholds_quick_fix_that_breaks_the_normal_variant` | removed, replaced by D12 |
| 1126 | `public_client_preserves_quick_fix_valid_in_all_variants` | returned at S4 by acceptance case "Proxy transparency" |
| 1142 | `public_client_withholds_quick_fix_that_breaks_the_test_profile` | removed, replaced by D12 |
| 1156 | `public_client_preserves_quick_fix_valid_under_the_test_profile` | returned at S4 by acceptance case "Proxy transparency" |
| 1178 | `public_client_withholds_quick_fix_that_breaks_another_target_owning_the_source` | removed, replaced by D12 |
| 1193 | `public_client_withholds_quick_fix_that_breaks_another_target_under_the_test_profile` | removed, replaced by D12 |
| 1208 | `public_client_preserves_quick_fix_valid_in_another_owning_target` | returned at S4 by acceptance case "Proxy transparency" |
| 1231 | `public_client_withholds_quick_fix_when_owner_environment_includes_mutation` | removed, replaced by D12 |
| 1278 | `public_client_preserves_quick_fix_when_other_target_does_not_read_the_source` | returned at S4 by acceptance case "Proxy transparency" |
| 1295 | `public_client_withholds_quick_fix_that_breaks_a_peer_workspace_member_including_the_source` | removed, replaced by D12 |
| 1317 | `public_client_preserves_quick_fix_valid_for_a_peer_workspace_member_including_the_source` | returned at S4 by acceptance case "Proxy transparency" |
| 1349 | `public_client_withholds_quick_fix_when_peer_feature_context_mutates_default_member` | removed, replaced by D12 |
| 1372 | `public_client_preserves_quick_fix_without_mutation_for_peer_enabled_default_member` | returned at S4 by acceptance case "Proxy transparency" |
| 1564 | `public_client_withholds_quick_fix_that_breaks_the_test_profile_of_a_saved_dependency` | removed, replaced by D12 |
| 1587 | `public_client_preserves_quick_fix_valid_for_both_profiles_of_a_saved_dependency` | returned at S4 by acceptance case "Proxy transparency" |
| 1618 | `public_client_preserves_quick_fix_in_simple_member_with_excluded_leaf_dependency` | returned at S4 by acceptance case "Proxy transparency" |
| 1651 | `public_client_withholds_quick_fix_that_breaks_an_excluded_leaf_depending_on_exact_source_bytes` | removed, replaced by D12 |
| 1682 | `public_client_withholds_quick_fix_that_breaks_the_default_feature_binary_owner_via_an_excluded_leaf_workspace` | removed, replaced by D12 |
| 1714 | `public_client_preserves_quick_fix_valid_for_the_library_and_default_feature_binary_owners_via_an_excluded_leaf_workspace` | returned at S4 by acceptance case "Proxy transparency" |
| 1750 | `public_client_preserves_quick_fix_when_build_false_ignores_a_symlinked_root_build_script` | returned at S4 by acceptance case "Proxy transparency" |
| 1775 | `public_client_withholds_quick_fix_that_breaks_a_second_module_loading_the_same_source` | removed, replaced by D12 |
| 1799 | `public_client_preserves_quick_fix_valid_in_both_modules_loading_the_same_source` | returned at S4 by acceptance case "Proxy transparency" |

### `src/lsp/external.rs`

| line | test | disposition |
|--:|---|---|
| 918 | `saved_compiler_errors_are_filtered_by_primary_document_not_exit_status` | returned at S4 by S4 task 5 |
| 946 | `formatter_runs_with_an_active_host_admission` | returned at S4 by acceptance case "One-slot editor" |
| 973 | `mixed_applicability_or_foreign_spans_reject_the_whole_quick_fix` | removed, replaced by D12 |
| 1000 | `compiler_actions_offer_only_machine_applicable_edits_in_the_requested_range` | removed, replaced by D12 |
| 1025 | `denied_external_requests_never_execute_tools_or_build_scripts` | removed, replaced by D58 |
| 1076 | `untrusted_and_outside_workspace_checks_are_refused` | returned at S4 by acceptance case "Single saved-check source" |
| 1095 | `formatting_through_symlinked_workspace_root_is_contained` | returned at S4 by S4 task 6 |

### `src/lsp/json_view.rs`

| line | test | disposition |
|--:|---|---|
| 177 | `nested_objects_round_trip_compact` | removed, replaced by D53 |
| 190 | `strings_round_trip_escapes_and_unicode` | removed, replaced by D53 |
| 199 | `control_characters_are_escaped_on_output` | removed, replaced by D53 |
| 208 | `large_unsigned_and_negative_integers_keep_exact_values` | removed, replaced by D53 |
| 221 | `object_keeps_insertion_order_and_first_match_wins` | removed, replaced by D53 |
| 232 | `floats_keep_their_kind_on_round_trip` | removed, replaced by D53 |
| 240 | `non_finite_floats_serialize_as_null` | removed, replaced by D53 |
| 246 | `accessors_return_none_on_type_mismatch` | removed, replaced by D53 |
| 278 | `malformed_input_is_rejected` | returned at S4 by acceptance case "Malformed frame recovery" |

### `src/lsp/session_cases.rs`

| line | test | disposition |
|--:|---|---|
| 261 | `full_event_backlog_rejects_requests_without_blocking_cancellation` | returned at S4 by S4 task 4 |
| 341 | `saturated_diagnostic_refresh_preserves_every_accepted_request` | returned at S4 by acceptance case "One reply per request" |
| 382 | `syntax_reads_survive_other_edits_but_not_reopening_their_document` | returned at S4 by acceptance case "Read survives edit" |
| 424 | `editing_a_dependency_replaces_the_published_parent_report` | returned at S4 by S4 task 5 |
| 463 | `canceled_worker_failures_do_not_isolate_a_reused_request_id` | returned at S4 by acceptance case "Cancelled id reuse" |
| 530 | `a_closed_module_changed_during_analysis_cannot_certify_a_pull_report` | returned at S4 by acceptance case "Diagnostics mode" |
| 597 | `pull_identity_tracks_closed_dependencies_even_with_no_diagnostics` | returned at S4 by acceptance case "Pull identity" |
| 614 | `overlay_pull_tracks_same_length_binary_reads_but_not_unrelated_sources` | returned at S4 by S4 task 5 |
| 638 | `push_mode_negotiates_without_pull_provider_and_suppresses_superseded_reports` | returned at S4 by acceptance case "Diagnostics mode" |
| 691 | `pull_mode_negotiates_diagnostic_provider_and_does_not_push` | returned at S4 by acceptance case "Diagnostics mode" |
| 713 | `queued_push_diagnostic_for_superseded_version_is_dropped_before_dispatch` | returned at S4 by acceptance case "Diagnostics mode" |
| 741 | `pull_diagnostics_reports_result_id_and_incremental_unchanged_reports` | returned at S4 by acceptance case "Pull identity" |
| 801 | `pull_ids_ignore_object_order_but_track_nested_diagnostic_data` | returned at S4 by S4 task 5 |
| 875 | `pull_diagnostic_result_id_depends_on_dependencies_and_configuration` | returned at S4 by acceptance case "Pull identity" |
| 932 | `same_version_pull_reopen_changes_result_id_and_excludes_old_reports` | returned at S4 by S4 task 5 |
| 973 | `pull_stale_diagnostics_return_error_for_superseded_request` | returned at S4 by S4 task 5 |
| 1016 | `superseded_generations_and_unsynced_documents_are_excluded_from_diagnostics` | returned at S4 by acceptance case "Diagnostics mode" |
| 1079 | `failure_keys_distinguish_operation_path_and_input` | returned at S4 by acceptance case "Quarantine" |
| 1131 | `failure_key_tool_probe_helper` | returned at S4 by S4 task 1 |
| 1189 | `failure_key_tracks_formatter_tool_identity` | returned at S4 by S4 task 1 |
| 1208 | `supervisor_isolates_repeated_failures_and_resets_when_input_changes` | returned at S4 by acceptance case "Quarantine" |
| 1301 | `supervisor_honors_failure_ages_before_isolation` | returned at S4 by S4 task 1 |
| 1369 | `overload_queue_and_lifecycle_record_preserve_document_state` | returned at S4 by S4 task 1 |
| 1457 | `event_backlog_processes_frames_in_order_without_loss` | returned at S4 by S4 task 1 |
| 1481 | `definition_fixture_returns_locations_over_framed_stdio` | returned at S4 by acceptance case "Proxy transparency" |
| 1522 | `hover_fixture_returns_contents_and_range_over_framed_stdio` | returned at S4 by acceptance case "Proxy transparency" |
| 1559 | `completion_fixture_returns_items_and_incomplete_flag_over_framed_stdio` | returned at S4 by acceptance case "Proxy transparency" |
| 1607 | `references_fixture_returns_locations_over_framed_stdio` | returned at S4 by acceptance case "Proxy transparency" |
| 1655 | `signature_help_fixture_returns_active_signature_over_framed_stdio` | returned at S4 by acceptance case "Proxy transparency" |
| 1714 | `unavailable_saved_diagnostics_do_not_clear_the_current_overlay_report` | returned at S4 by S4 task 5 |
| 1777 | `untrusted_workspace_never_schedules_external_check_on_save` | removed, replaced by D58 |
| 1801 | `document_uris_normalize_before_storage_and_diagnostics_matching` | returned at S4 by S4 task 2 |
| 1874 | `incomplete_rename_analysis_maps_to_incomplete_error` | returned at S4 by acceptance case "Incomplete rename" |
| 1935 | `background_diagnostic_from_older_snapshot_is_superseded_after_newer_dispatch` | returned at S4 by acceptance case "Diagnostics mode" |
| 2010 | `failure_keys_group_cursor_and_rename_variants_of_one_operation` | returned at S4 by test `failure_keys_group_cursor_and_rename_variants_of_one_operation` |
| 2045 | `failure_keys_include_closed_workspace_files_for_checks` | returned at S4 by test `failure_keys_include_closed_workspace_files_for_checks` |
| 2080 | `repeated_failures_at_different_cursors_share_one_isolation_record` | returned at S4 by test `repeated_failures_at_different_cursors_share_one_isolation_record` |
| 2164 | `rename_rejects_an_in_root_retarget_and_retries_a_closed_source_race` | returned at S4 by S4 task 1 |
| 2222 | `rename_rechecks_non_rust_extensions_even_outside_the_edit_targets` | returned at S4 by S4 task 1 |
| 2276 | `code_actions_reject_an_alias_retargeted_to_identical_bytes` | returned at S4 by S4 task 1 |
| 2318 | `rename_rejects_a_new_integration_target_created_after_dispatch` | returned at S4 by S4 task 1 |
| 2367 | `rename_rejects_a_new_target_created_through_a_symlinked_tests_dir_after_dispatch` | returned at S4 by S4 task 1 |
| 2417 | `rename_after_dispatch_through_a_symlinked_tests_dir_respects_disabled_autotests` | returned at S4 by S4 task 1 |
| 2478 | `rename_rejects_a_new_standalone_root_created_after_dispatch` | returned at S4 by S4 task 1 |
| 2548 | `rename_rejects_an_unwritten_caller_made_a_target_by_a_new_tests_symlink` | returned at S4 by S4 task 1 |
| 2848 | `references_and_rename_accept_a_data_only_symlinked_fixture_dir` | returned at S4 by S4 task 1 |
| 2869 | `references_and_rename_reject_a_real_main_through_a_symlinked_fixture_dir` | returned at S4 by S4 task 1 |
| 2890 | `references_and_rename_reject_a_real_main_existing_under_a_fixture_link_at_capture` | returned at S4 by S4 task 4 |
| 2952 | `references_reject_a_saved_target_created_after_the_worker_result` | returned at S4 by test `references_reject_a_saved_target_created_after_the_worker_result` |
| 2968 | `references_reject_a_saved_build_target_created_after_the_worker_result` | returned at S4 by test `references_reject_a_saved_build_target_created_after_the_worker_result` |
| 2984 | `references_reject_an_enabled_test_symlinked_outside_the_root_after_the_worker_result` | returned at S4 by test `references_reject_an_enabled_test_symlinked_outside_the_root_after_the_worker_result` |
| 3000 | `rename_rejects_a_new_build_target_created_after_dispatch` | returned at S4 by S4 task 1 |
| 3016 | `rename_rejects_an_enabled_test_symlinked_outside_the_root_after_dispatch` | returned at S4 by S4 task 1 |
| 3032 | `rename_after_dispatch_with_disabled_autotests_ignores_a_new_undeclared_test_file` | returned at S4 by S4 task 1 |
| 3100 | `code_actions_reject_a_second_owner_created_after_the_worker_result` | returned at S4 by S4 task 1 |
| 3164 | `overlay_read_survives_a_missing_leaf_but_not_retargeting` | returned at S4 by S4 task 1 |
| 3181 | `rename_rechecks_the_destination_of_an_aliased_overlay_read` | returned at S4 by S4 task 1 |
| 3263 | `code_actions_reject_compiler_reads_that_differ_from_open_buffers` | returned at S4 by acceptance case "Closed dependency change" |
| 3308 | `compiler_insertions_are_versioned_and_rejected_after_reopen` | returned at S4 by acceptance case "Same-version reopen" |
| 3363 | `saved_pull_revalidates_closed_binary_inputs` | returned at S4 by acceptance case "Pull identity" |
| 3406 | `saved_errors_follow_diagnostic_mode_and_never_replace_unsaved_text` | returned at S4 by acceptance case "Diagnostics mode" |
| 3494 | `rename_through_symlinked_root_is_contained_in_canonical_workspace` | returned at S4 by S4 task 1 |

### `src/lsp/session.rs`

| line | test | disposition |
|--:|---|---|
| 1996 | `overflow_recovers_only_lost_documents_at_their_latest_versions` | returned at S4 by S4 task 2 |
| 2088 | `failed_push_refresh_withdraws_prior_errors_and_warns_after_the_last_attempt` | returned at S4 by S4 task 5 |
| 2154 | `lost_reopen_starts_a_new_generation_and_resets_the_version_floor` | returned at S4 by S4 task 2 |
| 2192 | `overflow_closes_queued_opens_before_resync_and_reopen` | returned at S4 by S4 task 2 |
| 2526 | `queued_document_mutation_after_rename_enqueue_stales_its_commit` | returned at S4 by acceptance case "No stale edit" |
| 2552 | `queued_mutation_admitted_before_request_processing_stales_its_commit` | returned at S4 by acceptance case "No stale edit" |
| 2586 | `dropped_document_updates_after_rename_enqueue_stale_its_commit` | returned at S4 by acceptance case "No stale edit" |
| 2619 | `untracked_open_identity_blocks_references_and_prepare` | returned at S4 by S4 task 1 |
| 2655 | `queued_document_mutation_after_reference_enqueue_stales_its_commit` | returned at S4 by test `queued_document_mutation_after_reference_enqueue_stales_its_commit` |
| 2681 | `rejected_change_withdraws_published_push_diagnostics` | returned at S4 by acceptance case "Diagnostics mode" |
| 2756 | `invalid_did_open_withdraws_push_diagnostics_once` | returned at S4 by acceptance case "Diagnostics mode" |
| 2819 | `collapsed_open_close_pairs_release_spill_capacity_for_later_opens` | returned at S4 by S4 task 2 |
| 2836 | `unknown_open_identity_blocks_edits_until_its_close_is_accounted` | returned at S4 by S4 task 1 |
| 2861 | `queued_close_does_not_release_another_documents_spill_slot` | returned at S4 by S4 task 2 |
| 2893 | `overflow_close_of_preopened_document_is_not_released_as_spill_pair` | returned at S4 by S4 task 2 |
| 2903 | `overflow_open_with_unreadable_version_keeps_unsynced_placeholder` | returned at S4 by S4 task 2 |
| 2916 | `undrained_spill_loss_blocks_in_flight_rename_commit` | returned at S4 by acceptance case "No stale edit" |
| 2937 | `shutdown_does_not_publish_or_resynchronize_overflowed_notifications` | returned at S4 by S4 task 1 |
| 2967 | `failed_diagnostic_publication_is_a_transport_error` | returned at S4 by S4 task 1 |
| 2980 | `unreadable_open_keeps_unrelated_pending_reply_and_shutdown_live` | returned at S4 by S4 task 2 |
| 3027 | `invalid_json_and_out_of_phase_calls_do_not_abort_live_sessions` | returned at S4 by acceptance case "Malformed frame recovery" |
| 3063 | `pull_diagnostics_refused_while_dependency_identity_unknown` | returned at S4 by S4 task 5 |
| 3118 | `adjacent_saves_retain_both_check_reports_for_pull` | returned at S4 by S4 task 5 |
| 3178 | `saturated_did_save_yields_check_intent_or_feedback` | returned at S4 by S4 task 5 |
| 3235 | `overflowed_save_behind_queued_open_dispatches_after_open_or_reports_drop` | returned at S4 by S4 task 5 |
| 3316 | `saturated_v2_save_behind_active_v1_check_yields_successor_or_drop_warning` | returned at S4 by acceptance case "Diagnostics mode" |
| 3408 | `completed_check_under_unknown_identity_is_not_repeated_on_recovery` | returned at S4 by S4 task 5 |

### `src/lsp/workers_cases.rs`

| line | test | disposition |
|--:|---|---|
| 41 | `operation_roles_route_syntax_semantic_and_external_operations` | removed, replaced by D12 |
| 77 | `external_worker_command_launches_current_executable_with_external_role` | removed, replaced by D51 |
| 118 | `terminating_external_tools_stops_their_children` | returned at S2 by S2 task 16 |
| 143 | `external_worker_termination_preserves_shared_processes` | removed, replaced by D16 |
| 176 | `serve_lsp_stdio` | returned at S4 by S4 task 9 |
| 183 | `syntax_and_semantic_requests_hit_separate_worker_processes` | removed, replaced by D12 |
| 268 | `selections_include_the_exact_declaration_before_its_enclosing_item` | returned at S4 by S4 task 4 |
| 342 | `diagnostics_enforce_package_lints_and_declared_cfg_names` | returned at S4 by S4 task 5 |
| 363 | `diagnostics_refresh_the_effective_compiler_environment` | returned at S4 by S4 task 5 |
| 387 | `actions_obey_lint_levels_and_the_package_environment` | returned at S4 by S4 task 4 |
| 416 | `interactive_depth_limits_refuse_deep_syntax_and_raised_macro_recursion` | returned at S6 by S6 task 13 |
| 477 | `references_include_only_resolved_binary_uses_across_harnesses` | returned at S4 by S4 task 4 |
| 519 | `references_cover_normal_and_test_only_uses_once` | returned at S4 by S4 task 4 |
| 549 | `references_include_default_feature_gated_child_uses` | returned at S4 by S4 task 4 |
| 561 | `references_and_rename_refuse_an_unwritten_auto_discovered_target` | returned at S4 by S4 task 4 |
| 617 | `references_refuse_a_symlinked_tests_target_unsaved_saved_and_closed` | returned at S4 by S4 task 4 |
| 693 | `references_and_rename_ignore_an_unsaved_file_when_autotests_are_disabled` | returned at S4 by S4 task 4 |
| 738 | `references_and_rename_ignore_unrelated_scratch_but_refuse_a_declared_test_when_autotests_are_disabled` | returned at S4 by S4 task 4 |
| 813 | `references_and_rename_refuse_saved_symlinked_tests_src_main_caller` | returned at S4 by S4 task 4 |
| 873 | `references_and_rename_ignore_saved_symlinked_tests_src_main_caller_when_autotests_are_disabled` | returned at S4 by S4 task 4 |
| 919 | `references_and_rename_refuse_relative_bin_target_when_package_root_is_named_tests` | returned at S4 by S4 task 4 |
| 978 | `references_and_rename_refuse_unsaved_caller_via_symlinked_tests_cli` | returned at S4 by S4 task 4 |
| 1043 | `references_and_rename_ignore_unsaved_caller_via_symlinked_tests_cli_when_autotests_are_disabled` | returned at S4 by S4 task 4 |
| 1135 | `references_and_rename_do_not_silently_omit_enabled_dangling_tests_overlay_caller` | returned at S4 by S4 task 4 |
| 1222 | `references_and_rename_ignore_symlinked_external_build_script_when_build_is_disabled` | returned at S4 by S4 task 4 |
| 1242 | `references_and_rename_refuse_symlinked_external_build_script_when_build_is_enabled` | returned at S4 by acceptance case "Incomplete references" |
| 1262 | `diagnostics_reject_unsaved_dependency_metadata` | returned at S4 by S4 task 5 |
| 1323 | `formatting_uses_package_edition_and_recovers_after_config_repair` | returned at S4 by S4 task 6 |
| 1373 | `parent_references_require_full_resync_after_rejected_child_edit` | returned at S4 by S4 task 2 |
| 1427 | `closing_an_overlay_after_rejected_references_restores_disk_uses` | returned at S4 by S4 task 2 |
| 1451 | `semantic_failure_isolation_expires_when_a_closed_module_changes` | returned at S4 by test `semantic_failure_isolation_expires_when_a_closed_module_changes` |

### `src/measurement/edits.rs`

| line | test | disposition |
|--:|---|---|
| 520 | `private_trials_share_the_edit_and_start_each_operation_from_save` | returned at S2 by S2 task 32 |

### `src/measurement/stats.rs`

| line | test | disposition |
|--:|---|---|
| 444 | `p95_ratio_uses_both_original_percentiles_and_reports_the_interval_separately` | returned at S2 by S2 task 36 |
| 457 | `p95_resampling_keeps_entire_sequences_and_matched_pairs_together` | returned at S2 by S2 task 36 |
| 474 | `p95_ratio_requires_independent_sequences_and_resolved_timings` | returned at S2 by S2 task 36 |

### `src/measurement/workloads.rs`

| line | test | disposition |
|--:|---|---|
| 1107 | `iterator_pipeline_checks_the_product_before_subtraction` | returned at S3 by S3 task 22 |

### `src/plan/manifest/packages/tests.rs`

| line | test | disposition |
|--:|---|---|
| 34 | `workspace_linker_overrides_home_only_for_the_configured_target` | returned at S2 by S2 task 7 |
| 99 | `conditional_linker_follows_effective_target_cfg_and_config_origin` | returned at S2 by S2 task 7 |
| 120 | `conditional_linker_rejects_distinct_matches_unless_triple_wins` | returned at S2 by S2 task 7 |
| 142 | `configured_linker_precedes_explicit_rustflags_linker` | returned at S2 by S2 task 9 |
| 174 | `build_script_env_keeps_configured_linker_out_of_encoded_rustflags` | returned at S2 by acceptance case "Build-script agreement" |
| 205 | `preselected_raw_flags_keep_final_cfg_dependency_linker_and_script_env` | returned at S2 by S2 task 9 |
| 264 | `cfg_probe_flags_seed_without_conditional_selectors` | returned at S2 by S2 task 9 |
| 292 | `explicit_target_script_identity_hashes_the_run_linker_separately` | returned at S2 by S2 task 14 |
| 341 | `conditional_linker_cannot_silently_default_when_selection_fails` | returned at S2 by S2 task 7 |

### `src/plan/settings.rs`

| line | test | disposition |
|--:|---|---|
| 524 | `storage_admission_is_execution_only_not_codegen_policy` | removed, replaced by D11 |
| 540 | `reporting_controls_are_presentation_only` | removed, replaced by owner decision 4 |
| 566 | `cargo_build_settings_affect_generated_inputs` | returned at S2 by S2 task 14 |

### `src/syntax/tests.rs`

| line | test | disposition |
|--:|---|---|
| 4 | `every_line_ending_counts_once_including_terminal_empty_lines` | returned at S4 by S4 task 2 |
| 11 | `exact_utf16_boundaries_exclude_partial_scalars_and_newlines` | returned at S4 by acceptance case "UTF-16 edit transaction" |
| 36 | `ordered_changes_are_atomic_and_only_full_sync_repairs_lost_versions` | returned at S4 by acceptance case "UTF-16 edit transaction" |
| 82 | `a_delayed_full_sync_cannot_undo_a_newer_rejected_change` | returned at S4 by acceptance case "UTF-16 edit transaction" |
| 100 | `cancelled_edit_batch_preserves_snapshot_and_requires_a_newer_full_sync` | returned at S4 by S4 task 2 |
| 141 | `oversized_batch_is_rejected_without_committing_a_prefix` | returned at S4 by acceptance case "UTF-16 edit transaction" |
| 159 | `thousands_of_ordered_edits_preserve_distant_crlf_and_utf16_positions` | returned at S4 by S4 task 2 |
| 196 | `clamped_empty_line_edits_join_crlf_on_either_block_edge` | returned at S4 by S4 task 2 |
