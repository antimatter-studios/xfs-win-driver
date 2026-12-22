//! The installer's `UpgradeCode`s belong to this driver alone (#36).
//!
//! Windows Installer and Burn take two packages with one `UpgradeCode` for
//! two versions of one product, so a code copied from a sibling driver lets
//! installing one remove the other. These checks read the WiX sources as
//! text and need no Windows.

use std::fs;
use std::path::PathBuf;

/// The bundle and MSI codes of the sibling Windows drivers.
const SIBLINGS: &[(&str, &str)] = &[
    ("ext4-win-driver", "b6d4e8a1-3f29-4c7d-9e22-1a8c5d6f7e34"),
    ("ext4-win-driver", "d6f3a7c2-9b14-4e7a-9b23-7c5f1f4a8e91"),
    ("erofs-win-driver", "e9306668-8966-4595-87e9-eafbf47e395e"),
    ("erofs-win-driver", "10e72b63-3bd8-430c-8998-4ec40db7646e"),
    ("btrfs-win-driver", "d7895b80-7f60-492e-9e0f-77977ada0f41"),
    ("btrfs-win-driver", "34068772-b33b-4c6d-9a67-8b63b2eceb8c"),
];

/// The one `UpgradeCode` a WiX source declares, in lower case.
fn upgrade_code(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let codes: Vec<&str> = text
        .split("UpgradeCode=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert_eq!(
        codes.len(),
        1,
        "{rel} declares {codes:?}, not one UpgradeCode"
    );
    codes[0]
        .trim_matches(|c| c == '{' || c == '}')
        .to_ascii_lowercase()
}

#[test]
fn the_upgrade_codes_are_no_other_drivers() {
    let bundle = upgrade_code("installer/Bundle.wxs");
    let msi = upgrade_code("installer/Product.wxs");
    assert_ne!(bundle, msi, "the bundle and the MSI share an UpgradeCode");
    for (file, code) in [("Bundle.wxs", &bundle), ("Product.wxs", &msi)] {
        assert_eq!(code.len(), 36, "{file}: {code} is not a GUID");
        for (sibling, theirs) in SIBLINGS {
            assert_ne!(code, theirs, "{file} has {sibling}'s UpgradeCode");
        }
    }
}
