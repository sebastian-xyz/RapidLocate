//! KMZ: a ZIP archive with a KML document inside (`doc.kml`, or the first `.kml`), read with
//! [`crate::zip`] in memory.

/// A KML document larger than this inside a KMZ is refused (zip bombs).
const MAX_KML_BYTES: u64 = 256 * 1024 * 1024;

/// The bytes of the KML document in a KMZ archive.
pub(super) fn first_kml(zip: &[u8]) -> Result<Vec<u8>, String> {
    let rank = |name: &str| {
        if name.eq_ignore_ascii_case("doc.kml") {
            Some(0)
        } else if name.to_ascii_lowercase().ends_with(".kml") {
            Some(1)
        } else {
            None
        }
    };
    crate::zip::entry_ranked(zip, rank, MAX_KML_BYTES).map_err(|e| {
        if e == crate::zip::NO_ENTRY {
            "no KML document in the archive".into()
        } else {
            e
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapidlocate_testkit::{Compression, zip};

    #[test]
    fn finds_doc_kml_first_then_any_kml() {
        let archive = zip(&[
            ("files/photo.jpg", b"x".as_slice(), Compression::Stored),
            ("other.KML", b"<kml>other</kml>", Compression::Deflated),
            ("doc.kml", b"<kml>doc</kml>", Compression::Deflated),
        ]);
        assert_eq!(first_kml(&archive).unwrap(), b"<kml>doc</kml>");
        let without_doc = zip(&[("a/track.kml", b"<kml/>".as_slice(), Compression::Stored)]);
        assert_eq!(first_kml(&without_doc).unwrap(), b"<kml/>");
    }

    #[test]
    fn refuses_bombs_lies_and_damage() {
        let honest = zip(&[("doc.kml", b"<kml/>".as_slice(), Compression::Deflated)]);
        // The size record says 6 bytes; claim 3 and the extra bytes must be noticed.
        let mut lying = honest.clone();
        let central = lying
            .windows(4)
            .rposition(|w| w == crate::zip::CENTRAL_FILE_HEADER.to_le_bytes())
            .unwrap();
        lying[central + 24..central + 28].copy_from_slice(&3u32.to_le_bytes());
        assert!(first_kml(&lying).is_err());

        let mut flipped = honest.clone();
        let data = 30 + "doc.kml".len();
        flipped[data] ^= 0xff;
        assert!(first_kml(&flipped).is_err(), "damaged data or checksum");

        let bomb = zip(&[(
            "doc.kml",
            vec![b' '; 300 * 1024 * 1024].as_slice(),
            Compression::Deflated,
        )]);
        assert!(bomb.len() < 2 * 1024 * 1024, "compresses well");
        assert_eq!(first_kml(&bomb).unwrap_err(), "entry too large");

        assert!(first_kml(b"PK\x03\x04 not really").is_err());
        assert!(first_kml(&honest[..honest.len() - 5]).is_err(), "truncated");
        let no_kml = zip(&[("readme.txt", b"hi".as_slice(), Compression::Stored)]);
        assert_eq!(
            first_kml(&no_kml).unwrap_err(),
            "no KML document in the archive"
        );
    }
}
