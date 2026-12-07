//! How a capture session goes lives in `capture_view`, where the capture source uses it to word its
//! own answers; this keeps the path the CLI knows.

pub use capture_view::{capture_lines, input_lines, session_lines, CaptureState, CaptureView};
