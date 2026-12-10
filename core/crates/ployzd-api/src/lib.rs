//! Machine API, local socket, and daemon lifecycle for one Ployz Machine.

pub mod daemon;
pub mod machine_api;
pub(crate) mod machine_api_socket;

#[cfg(test)]
mod build_tests;
#[cfg(test)]
mod docker_stream_tests;
#[cfg(test)]
mod register_tests;
#[cfg(test)]
#[path = "../../ployzd/tests/test_dir/mod.rs"]
mod test_dir;
