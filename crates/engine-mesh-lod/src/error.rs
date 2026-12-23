//! Error type shared by every fallible entry point in the crate.

/// Reasons an input mesh or option set is rejected at the API boundary.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum MeshLodError {
    /// The mesh has no vertices or no triangles. [`crate::simplify`](fn@crate::simplify) counts a mesh
    /// whose triangles are all degenerate (after welding) as having no triangles.
    #[error("mesh has no vertices or no triangles")]
    EmptyMesh,
    /// The index list length is not a multiple of three.
    #[error("index count {len} is not a multiple of three")]
    IndexCountNotMultipleOfThree {
        /// Length of the rejected index list.
        len: usize,
    },
    /// An index refers past the end of the vertex array.
    #[error("index {index} out of range for {vertex_count} vertices")]
    IndexOutOfRange {
        /// The offending index value.
        index: u32,
        /// Number of vertices the index had to stay below.
        vertex_count: usize,
    },
    /// A normal or UV array does not match the position count.
    #[error("{attribute} length {actual} does not match vertex count {expected}")]
    AttributeLengthMismatch {
        /// Name of the attribute array (`normals` or `uvs`).
        attribute: &'static str,
        /// The position count the array had to match.
        expected: usize,
        /// The array's actual length.
        actual: usize,
    },
    /// A position, normal, UV or instance-transform element is NaN or infinite.
    #[error("non-finite value in {attribute} at index {index}")]
    NonFiniteValue {
        /// Name of the array or value holding the element.
        attribute: &'static str,
        /// Index of the first non-finite element, or of the instance for a transform.
        index: usize,
    },
    /// An option value is out of range or contradictory.
    #[error("invalid option: {reason}")]
    InvalidOption {
        /// Which option was rejected and why.
        reason: String,
    },
    /// A merged mesh would need more vertices than a `u32` index can address.
    #[error("merged mesh exceeds u32 index range")]
    TooManyVertices,
}

impl MeshLodError {
    /// [`MeshLodError::InvalidOption`] with `reason`.
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidOption {
            reason: reason.into(),
        }
    }
}

/// Crate result alias.
pub type Result<T> = std::result::Result<T, MeshLodError>;

#[cfg(test)]
mod tests {
    use super::MeshLodError;

    #[test]
    fn messages_are_stable() {
        let cases = [
            (
                MeshLodError::EmptyMesh,
                "mesh has no vertices or no triangles",
            ),
            (
                MeshLodError::IndexCountNotMultipleOfThree { len: 4 },
                "index count 4 is not a multiple of three",
            ),
            (
                MeshLodError::IndexOutOfRange {
                    index: 9,
                    vertex_count: 3,
                },
                "index 9 out of range for 3 vertices",
            ),
            (
                MeshLodError::AttributeLengthMismatch {
                    attribute: "uvs",
                    expected: 3,
                    actual: 2,
                },
                "uvs length 2 does not match vertex count 3",
            ),
            (
                MeshLodError::NonFiniteValue {
                    attribute: "positions",
                    index: 1,
                },
                "non-finite value in positions at index 1",
            ),
            (
                MeshLodError::invalid("proxy_ratio must be in (0, 1]"),
                "invalid option: proxy_ratio must be in (0, 1]",
            ),
            (
                MeshLodError::TooManyVertices,
                "merged mesh exceeds u32 index range",
            ),
        ];
        for (error, message) in cases {
            assert_eq!(error.to_string(), message);
        }
    }
}
