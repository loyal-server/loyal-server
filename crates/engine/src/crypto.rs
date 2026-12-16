//! What handlers get as `crypto`. JS allocates the space for results, so that
//! it counts towards the limit.

use aws_lc_rs::{constant_time, digest, hmac};
use deno_core::op2;
use deno_error::JsErrorBox;

fn give(result: &[u8], out: &mut [u8]) -> Result<(), JsErrorBox> {
    if result.len() != out.len() {
        return Err(JsErrorBox::type_error("the result has another length"));
    }
    out.copy_from_slice(result);
    Ok(())
}

#[op2(fast)]
pub fn op_random(#[buffer] out: &mut [u8]) -> Result<(), JsErrorBox> {
    getrandom::fill(out).map_err(|_| JsErrorBox::generic("the system gives no random bytes"))
}

#[op2(fast)]
pub fn op_hash(
    is_512: bool,
    #[buffer] data: &[u8],
    #[buffer] out: &mut [u8],
) -> Result<(), JsErrorBox> {
    let kind = match is_512 {
        false => &digest::SHA256,
        true => &digest::SHA512,
    };
    give(digest::digest(kind, data).as_ref(), out)
}

#[op2(fast)]
pub fn op_hmac(
    is_512: bool,
    #[buffer] key: &[u8],
    #[buffer] data: &[u8],
    #[buffer] out: &mut [u8],
) -> Result<(), JsErrorBox> {
    let kind = match is_512 {
        false => hmac::HMAC_SHA256,
        true => hmac::HMAC_SHA512,
    };
    give(hmac::sign(&hmac::Key::new(kind, key), data).as_ref(), out)
}

/// Takes as long whether the first byte differs or the last.
#[op2(fast)]
pub fn op_equal(#[buffer] a: &[u8], #[buffer] b: &[u8]) -> bool {
    constant_time::verify_slices_are_equal(a, b).is_ok()
}
