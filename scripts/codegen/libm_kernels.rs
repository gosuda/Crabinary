//! Exercise the original libm kernels without the crate-wide feature matrix.
#![no_std]
#![forbid(unsafe_code)]

#[path = "../../vendor/libm/src/math/k_cos.rs"]
mod k_cos;
#[path = "../../vendor/libm/src/math/k_cosf.rs"]
mod k_cosf;
#[path = "../../vendor/libm/src/math/k_sin.rs"]
mod k_sin;
#[path = "../../vendor/libm/src/math/k_sinf.rs"]
mod k_sinf;
#[path = "../../vendor/libm/src/math/k_tanf.rs"]
mod k_tanf;

#[inline(never)]
pub fn sin(x: f64) -> f64 {
    k_sin::k_sin(x, 0.0, 0)
}

#[inline(never)]
pub fn cos(x: f64) -> f64 {
    k_cos::k_cos(x, 0.0)
}

#[inline(never)]
pub fn sinf(x: f64) -> f32 {
    k_sinf::k_sinf(x)
}

#[inline(never)]
pub fn cosf(x: f64) -> f32 {
    k_cosf::k_cosf(x)
}

#[inline(never)]
pub fn tanf(x: f64) -> f32 {
    k_tanf::k_tanf(x, false)
}
