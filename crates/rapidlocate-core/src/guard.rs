//! Third-party decoders (rawler, fitparser) still panic on some damaged or crafted files.
//! A bad file must give an error for that file, not take the app down.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `read`; a panic becomes `Err` with the panic message.
pub(crate) fn catch_panics<T>(read: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(read)).map_err(|panic| {
        panic
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "decoder panicked".into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_panics_into_errors() {
        assert_eq!(catch_panics(|| 2), Ok(2));
        let err = catch_panics(|| -> u8 { panic!("broken file") });
        assert_eq!(err, Err("broken file".to_string()));
    }
}
