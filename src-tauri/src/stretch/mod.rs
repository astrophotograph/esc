//! Turning what the telescope sends into something to look at.
//!
//! What is ESC's own is here: reading the telescope's raw frame formats
//! ([`decode_raw_frame`]) and choosing how a frame is processed. The image
//! processing itself (normalization, white balance, gradient removal, the
//! MTF stretch, FITS reading) is the `processinator` crate, shared with
//! Astra.

mod pipeline;

// The desktop binary does not use the decoder on its own yet
#[allow(unused_imports)]
pub use pipeline::{
    decode_raw_frame, process_fits_file, stretch_raw_frame, stretch_raw_frame_rgb, RawFrame,
    StretchParams,
};
