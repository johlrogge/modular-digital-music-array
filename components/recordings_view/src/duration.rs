//! How a length of time is written lives in `storage_primitives`, where the USB words use it too;
//! this keeps the path the views and the CLI know.

pub use storage_primitives::duration::{duration_text, Precision};
