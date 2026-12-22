//! Adapter from the host's single turn snapshot to the existing native modal UI.
use super::confirmation::Document;
use super::native;
use super::Live;

// Keep the exact host-owned snapshot and live predicate across the modal call.
// The native dialog only returns readback; the host still checks it again before
// handing the single POST to the transport.
pub(super) fn confirm_with<S>(
    owner: usize,
    units: &[u16],
    live: Live,
    show: S,
) -> Option<Vec<u16>>
where
    S: FnOnce(usize, &Document, Live) -> Option<Vec<u16>>,
{
    if owner == 0 || units.is_empty() || units.contains(&0) || !live() {
        return None;
    }
    let doc = Document { units: units.to_vec() };
    let receipt = show(owner, &doc, live.clone())?;
    if !live() || !doc.matches(&receipt) {
        return None;
    }
    Some(receipt)
}

// The production UI adapter. The host supplies the exact Main::owner token and
// snapshot; this does not authenticate an IPC caller or open any send path.
#[allow(dead_code)]
pub(super) fn native(owner: usize, units: &[u16], live: Live) -> Option<Vec<u16>> {
    confirm_with(owner, units, live, |owner, doc, live| {
        native::show(owner, doc, move || live())
    })
}
