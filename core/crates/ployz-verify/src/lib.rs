//! Model checks of Ployz protocols that tests rarely reach. Each module models one
//! protocol and its tests explore every interleaving within the bounds the module states.

#[cfg(test)]
mod acme_issuance;
#[cfg(test)]
mod approval_binding;
#[cfg(test)]
mod assignment;
#[cfg(test)]
mod backup_chain;
#[cfg(test)]
mod bound_work;
#[cfg(test)]
mod bridge_notes;
#[cfg(test)]
mod build_cohort;
#[cfg(test)]
mod build_handoff;
#[cfg(test)]
mod caddy_load;
#[cfg(test)]
mod certificate_transfer;
#[cfg(test)]
mod cp4_d3_zfs_only_fence;
#[cfg(test)]
mod drain_copy;
#[cfg(test)]
mod first_placement;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod join_consumption;
#[cfg(test)]
mod machine_order;
#[cfg(test)]
mod member_removal;
#[cfg(test)]
mod pool_ownership;
#[cfg(test)]
mod published_acks;
#[cfg(test)]
mod region_placement;
#[cfg(test)]
mod removal_marks;
#[cfg(test)]
mod retired_fence;
#[cfg(test)]
mod route_watch;
#[cfg(test)]
mod rule_end;
#[cfg(test)]
mod runner_standing;
#[cfg(test)]
mod runtime_rows;
#[cfg(test)]
mod sealing_recovery;
#[cfg(test)]
mod selected_commit;
#[cfg(test)]
mod service_floor;
#[cfg(test)]
mod service_path;
#[cfg(test)]
mod session_version;
#[cfg(test)]
mod settings;
#[cfg(test)]
mod sign_in_store;
#[cfg(test)]
mod stop_first_restore;
#[cfg(test)]
mod trash_restore;
#[cfg(test)]
mod upgrade_attempt;
#[cfg(test)]
mod volume_delete;
#[cfg(test)]
mod volume_keep;
#[cfg(test)]
mod watch_gap;
