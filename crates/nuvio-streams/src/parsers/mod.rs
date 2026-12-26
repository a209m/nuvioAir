pub mod debrid_metadata;
pub mod release_parser;

pub use debrid_metadata::{DebridStreamFacts, DebridStreamMetadata};
pub use release_parser::{
    BINARY_GIB_BYTES, MAX_RELEASE_NAME_CHARS, StreamReleaseFacts, StreamReleaseParser,
    StreamReleaseQuality,
};
