//! `attachView` returns a view or a status in one `long`: statuses sit in -4096..=-1, which no
//! pointer reaches, though arm64 Android's top-byte tags make real handles negative.

use crate::frame::{origami_status, origami_view, ORIGAMI_ERR_INTERNAL, ORIGAMI_OK};

/// The most negative status value; `ViewHandle.kt` mirrors it.
pub(crate) const STATUS_FLOOR: i64 = -4096;

pub(crate) fn pack(status: origami_status, view: *mut origami_view) -> i64 {
    if status != ORIGAMI_OK {
        return i64::from(status);
    }
    let handle = view as i64;
    // A null or status-range handle cannot be told from an error; report one.
    if handle == 0 || is_status(handle) {
        return i64::from(ORIGAMI_ERR_INTERNAL);
    }
    handle
}

pub(crate) fn is_status(value: i64) -> bool {
    (STATUS_FLOOR..0).contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::ORIGAMI_ERR_NO_GPU;

    #[test]
    fn a_top_byte_tagged_pointer_is_a_handle() {
        let tagged = 0xb400_007f_1234_5678_u64 as *mut origami_view;
        let packed = pack(ORIGAMI_OK, tagged);
        assert!(packed < 0, "the tag makes the handle negative");
        assert!(!is_status(packed));
        assert_eq!(packed as u64 as *mut origami_view, tagged);
    }

    #[test]
    fn a_plain_pointer_is_a_handle() {
        let plain = 0x0000_7fff_1234_5678_u64 as *mut origami_view;
        assert_eq!(pack(ORIGAMI_OK, plain), 0x0000_7fff_1234_5678);
    }

    #[test]
    fn statuses_and_null_stay_statuses() {
        let tagged = 0xb400_007f_1234_5678_u64 as *mut origami_view;
        assert_eq!(
            pack(ORIGAMI_ERR_NO_GPU, tagged),
            i64::from(ORIGAMI_ERR_NO_GPU)
        );
        assert!(is_status(pack(ORIGAMI_OK, std::ptr::null_mut())));
        assert!(!is_status(0));
    }
}
