use ployz_core::{Hint, RpcErrorCode, VolumeName};

use super::MirrorName;

fn names(names: &[&str]) -> Vec<VolumeName> {
    (names.iter())
        .map(|name| VolumeName::parse(*name).unwrap())
        .collect()
}

#[test]
fn a_mirror_name_splits_at_the_one_volume_it_starts_with() {
    let mirror = MirrorName::resolve(&names(&["data", "logs"]), "data-web-2").unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("data", "web-2")
    );
    let mirror = MirrorName::resolve(&names(&["my-data", "logs"]), "my-data-fsn-2").unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("my-data", "fsn-2")
    );

    let error = MirrorName::resolve(&names(&["data", "data-web"]), "data-web-2").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Ambiguous);
    let error = MirrorName::resolve(&names(&["logs"]), "data-web-2").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);
    assert_eq!(error.hints(), [Hint::valid(["logs"])]);
    let error = MirrorName::resolve(&names(&["data"]), "data").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);

    let mirror =
        MirrorName::named(&names(&["data", "data-3"]), "data-3", Some("machine-1")).unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("data-3", "machine-1")
    );
    let error =
        MirrorName::named(&names(&["data", "data-3"]), "data-4", Some("machine-1")).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);
}
