//! Only direct viewing links carry these extra namespaces. The producer
//! belongs to the receive directory, never the local publishing origin.
use moq_net::{Prefix, origin};

pub(crate) fn enabled() -> bool {
    std::env::var_os("MOQCAST_NEARBY_DUAL_RECEIVE").as_deref() == Some(std::ffi::OsStr::new("1"))
}

pub(crate) fn with_choices(
    receive: &origin::Producer,
) -> Result<origin::Producer, moq_tokio::Error> {
    let prefixes = ["moqcast.screen", "moqcast.view", "moqcast.lower"]
        .map(|path| Prefix::try_from(path).expect("static Nearby prefix"))
        .into_iter()
        .collect();
    // Local handles omit session provenance. Peer attribution lets a viewer
    // reject a choice routed over another connection even for the same scene.
    Ok(receive.scope("", &prefixes)?.with_link(origin::Link::Peer))
}
