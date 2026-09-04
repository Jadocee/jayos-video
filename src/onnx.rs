//! Enough ONNX protobuf to pin a model's batch dimension, and nothing else.
//!
//! WHY THIS EXISTS, WHICH IS NOT OBVIOUS
//!
//! The published export of the segmentation model does not load. Measured:
//!
//! ```text
//! Failed analyse for node #116 "/conv1/Conv" ConvHir
//!   Unifying shapes batch_size,16,128,128 and 1,16,128,128
//!   Impossible to unify Sym(batch_size) with Val(1)
//! ```
//!
//! The graph declares a symbolic `batch_size` on its input, and the exporter
//! also wrote 145 `value_info` entries -- its own shape-inference results --
//! every one of which repeats the symbol. Overriding the input fact is not
//! enough: the stale intermediate declarations contradict the concrete input
//! and inference refuses. `with_input_fact` plus `with_output_fact(default)`
//! fails the same way, and concretizing the symbol after `into_typed()` gets
//! one node further before failing in a `Resize` on a second symbol.
//!
//! What works is fixing the FILE: pin the symbolic dimensions to 1 and drop
//! `value_info` entirely, which costs nothing because it is derived data that
//! tract recomputes.
//!
//! THE ALTERNATIVE WAS TO SHIP A PREPROCESSED MODEL, and this is better. A
//! model in the repository is a binary blob to license, attribute and keep in
//! step; a model preprocessed at install time is a build step that can fail on
//! somebody's machine. Doing it here means the file somebody downloads is the
//! published one, byte for byte, and the fix travels with the code that needs
//! it.
//!
//! NO PROTOBUF LIBRARY. The wire format is four field types and a varint, the
//! rewrite touches three nested message types, and re-serialising preserves
//! every field this code does not understand -- so an ONNX feature nobody here
//! has heard of survives the round trip untouched. A dependency for this would
//! be larger than the file.

/// Protobuf wire types. Only these four exist in ONNX.
const WIRE_VARINT: u8 = 0;
const WIRE_I64: u8 = 1;
const WIRE_LEN: u8 = 2;
const WIRE_I32: u8 = 5;

/// Field numbers, from `onnx.proto3`.
mod field {
    /// `ModelProto.graph`
    pub const MODEL_GRAPH: u64 = 7;
    /// `GraphProto.input`
    pub const GRAPH_INPUT: u64 = 11;
    /// `GraphProto.output`
    pub const GRAPH_OUTPUT: u64 = 12;
    /// `GraphProto.value_info` -- the exporter's own shape inference, which is
    /// derived data and the thing in the way.
    pub const GRAPH_VALUE_INFO: u64 = 13;
    /// `ValueInfoProto.type`
    pub const VALUE_INFO_TYPE: u64 = 2;
    /// `TypeProto.tensor_type`
    pub const TYPE_TENSOR: u64 = 1;
    /// `TypeProto.Tensor.shape`
    pub const TENSOR_SHAPE: u64 = 2;
    /// `TensorShapeProto.dim`
    pub const SHAPE_DIM: u64 = 1;
    /// `TensorShapeProto.Dimension.dim_value`
    pub const DIM_VALUE: u64 = 1;
    /// `TensorShapeProto.Dimension.dim_param` -- the symbolic one.
    pub const DIM_PARAM: u64 = 2;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnnxError {
    /// The bytes ran out mid-field.
    Truncated,
    /// A wire type protobuf does not define. Groups (3 and 4) are deprecated
    /// and ONNX does not use them, so meeting one means this is not an ONNX
    /// file rather than that this parser is behind.
    WireType(u8),
    /// A varint longer than ten bytes, which cannot be a u64.
    Varint,
}

impl std::fmt::Display for OnnxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OnnxError::Truncated => write!(f, "the file ends in the middle of a field"),
            OnnxError::WireType(w) => write!(f, "wire type {w} is not one ONNX uses"),
            OnnxError::Varint => write!(f, "a varint is too long to be a number"),
        }
    }
}

impl std::error::Error for OnnxError {}

/// One field, as read off the wire.
enum Field<'a> {
    Varint(u64, u64),
    Fixed(u64, u8, &'a [u8]),
    Len(u64, &'a [u8]),
}

fn read_varint(b: &[u8], i: &mut usize) -> Result<u64, OnnxError> {
    let mut r: u64 = 0;
    let mut shift = 0;
    loop {
        let x = *b.get(*i).ok_or(OnnxError::Truncated)?;
        *i += 1;
        if shift >= 64 {
            return Err(OnnxError::Varint);
        }
        r |= ((x & 0x7f) as u64) << shift;
        if x & 0x80 == 0 {
            return Ok(r);
        }
        shift += 7;
    }
}

fn write_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let x = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(x);
            return;
        }
        out.push(x | 0x80);
    }
}

fn parse(b: &[u8]) -> Result<Vec<Field<'_>>, OnnxError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let key = read_varint(b, &mut i)?;
        let (num, wire) = (key >> 3, (key & 7) as u8);
        match wire {
            WIRE_VARINT => out.push(Field::Varint(num, read_varint(b, &mut i)?)),
            WIRE_I64 | WIRE_I32 => {
                let n = if wire == WIRE_I64 { 8 } else { 4 };
                let end = i + n;
                out.push(Field::Fixed(num, wire, b.get(i..end).ok_or(OnnxError::Truncated)?));
                i = end;
            }
            WIRE_LEN => {
                let n = read_varint(b, &mut i)? as usize;
                let end = i.checked_add(n).ok_or(OnnxError::Truncated)?;
                out.push(Field::Len(num, b.get(i..end).ok_or(OnnxError::Truncated)?));
                i = end;
            }
            other => return Err(OnnxError::WireType(other)),
        }
    }
    Ok(out)
}

fn emit_varint(out: &mut Vec<u8>, num: u64, v: u64) {
    write_varint(out, (num << 3) | WIRE_VARINT as u64);
    write_varint(out, v);
}

fn emit_len(out: &mut Vec<u8>, num: u64, body: &[u8]) {
    write_varint(out, (num << 3) | WIRE_LEN as u64);
    write_varint(out, body.len() as u64);
    out.extend_from_slice(body);
}

fn emit_field(out: &mut Vec<u8>, f: &Field<'_>) {
    match f {
        Field::Varint(n, v) => emit_varint(out, *n, *v),
        Field::Fixed(n, w, b) => {
            write_varint(out, (*n << 3) | *w as u64);
            out.extend_from_slice(b);
        }
        Field::Len(n, b) => emit_len(out, *n, b),
    }
}

/// What a rewrite changed, so a caller can report it rather than guess.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pinned {
    /// Symbolic dimensions replaced with a concrete size.
    pub dims: usize,
    /// `value_info` entries dropped.
    pub value_info: usize,
}

/// `TensorShapeProto.Dimension`: replace `dim_param` with `dim_value = batch`.
fn pin_dim(body: &[u8], batch: u64, n: &mut usize) -> Result<Vec<u8>, OnnxError> {
    let mut out = Vec::with_capacity(body.len());
    for f in parse(body)? {
        match f {
            Field::Len(num, _) if num == field::DIM_PARAM => {
                emit_varint(&mut out, field::DIM_VALUE, batch);
                *n += 1;
            }
            other => emit_field(&mut out, &other),
        }
    }
    Ok(out)
}

/// Rewrite the `dim` entries of a `TensorShapeProto`.
fn pin_shape(body: &[u8], batch: u64, n: &mut usize) -> Result<Vec<u8>, OnnxError> {
    let mut out = Vec::with_capacity(body.len());
    for f in parse(body)? {
        match f {
            Field::Len(num, b) if num == field::SHAPE_DIM => {
                emit_len(&mut out, num, &pin_dim(b, batch, n)?)
            }
            other => emit_field(&mut out, &other),
        }
    }
    Ok(out)
}

/// A rewrite of one message body: bytes in, bytes out, counting what changed.
///
/// Named because the nesting is four deep -- ValueInfo, Type, Tensor, Shape --
/// and each level is the same shape of function.
type Rewrite = fn(&[u8], u64, &mut usize) -> Result<Vec<u8>, OnnxError>;

/// Walk one nested length-delimited field, rewriting its body.
fn descend(
    body: &[u8],
    want: u64,
    batch: u64,
    n: &mut usize,
    inner: Rewrite,
) -> Result<Vec<u8>, OnnxError> {
    let mut out = Vec::with_capacity(body.len());
    for f in parse(body)? {
        match f {
            Field::Len(num, b) if num == want => emit_len(&mut out, num, &inner(b, batch, n)?),
            other => emit_field(&mut out, &other),
        }
    }
    Ok(out)
}

fn pin_tensor_type(b: &[u8], batch: u64, n: &mut usize) -> Result<Vec<u8>, OnnxError> {
    descend(b, field::TENSOR_SHAPE, batch, n, pin_shape)
}
fn pin_type(b: &[u8], batch: u64, n: &mut usize) -> Result<Vec<u8>, OnnxError> {
    descend(b, field::TYPE_TENSOR, batch, n, pin_tensor_type)
}
fn pin_value_info(b: &[u8], batch: u64, n: &mut usize) -> Result<Vec<u8>, OnnxError> {
    descend(b, field::VALUE_INFO_TYPE, batch, n, pin_type)
}

fn pin_graph(body: &[u8], batch: u64, counts: &mut Pinned) -> Result<Vec<u8>, OnnxError> {
    let mut out = Vec::with_capacity(body.len());
    for f in parse(body)? {
        match f {
            Field::Len(num, b) if num == field::GRAPH_INPUT || num == field::GRAPH_OUTPUT => {
                emit_len(&mut out, num, &pin_value_info(b, batch, &mut counts.dims)?)
            }
            // Dropped rather than rewritten. It is the exporter's own shape
            // inference -- derived data tract recomputes -- and it is what the
            // symbol is baked into 145 times over.
            Field::Len(num, _) if num == field::GRAPH_VALUE_INFO => counts.value_info += 1,
            other => emit_field(&mut out, &other),
        }
    }
    Ok(out)
}

/// Pin every symbolic dimension in a model's inputs and outputs to `batch`, and
/// drop the exporter's `value_info`.
///
/// Every field this code does not name is copied through byte for byte, so a
/// model using ONNX features nobody here has heard of survives untouched.
pub fn pin_batch(model: &[u8], batch: u64) -> Result<(Vec<u8>, Pinned), OnnxError> {
    let mut counts = Pinned::default();
    let mut out = Vec::with_capacity(model.len());
    for f in parse(model)? {
        match f {
            Field::Len(num, b) if num == field::MODEL_GRAPH => {
                emit_len(&mut out, num, &pin_graph(b, batch, &mut counts)?)
            }
            other => emit_field(&mut out, &other),
        }
    }
    Ok((out, counts))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a protobuf message from (field, body) pairs.
    fn msg(fields: &[(u64, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, b) in fields {
            emit_len(&mut out, *n, b);
        }
        out
    }

    fn varint_msg(n: u64, v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        emit_varint(&mut out, n, v);
        out
    }

    /// A ValueInfoProto whose single dimension is the symbol `name`.
    fn symbolic_input(name: &str) -> Vec<u8> {
        let mut dim = Vec::new();
        emit_len(&mut dim, field::DIM_PARAM, name.as_bytes());
        let shape = msg(&[(field::SHAPE_DIM, dim)]);
        let tensor = msg(&[(field::TENSOR_SHAPE, shape)]);
        let ty = msg(&[(field::TYPE_TENSOR, tensor)]);
        msg(&[(field::VALUE_INFO_TYPE, ty)])
    }

    #[test]
    fn a_symbolic_dimension_becomes_a_concrete_one() {
        let graph = msg(&[(field::GRAPH_INPUT, symbolic_input("batch_size"))]);
        let model = msg(&[(field::MODEL_GRAPH, graph)]);
        let (out, counts) = pin_batch(&model, 1).unwrap();
        assert_eq!(counts.dims, 1);
        assert_eq!(counts.value_info, 0);
        // The symbol's bytes are gone and a dim_value is there instead.
        assert!(!out.windows(10).any(|w| w == b"batch_size"));
        assert!(out.len() < model.len(), "a 2-byte varint is shorter than a 10-byte string");
    }

    #[test]
    fn value_info_is_dropped_entirely() {
        let graph = msg(&[
            (field::GRAPH_INPUT, symbolic_input("batch")),
            (field::GRAPH_VALUE_INFO, symbolic_input("batch")),
            (field::GRAPH_VALUE_INFO, symbolic_input("batch")),
            (field::GRAPH_OUTPUT, symbolic_input("batch")),
        ]);
        let model = msg(&[(field::MODEL_GRAPH, graph)]);
        let (_, counts) = pin_batch(&model, 1).unwrap();
        assert_eq!(counts.value_info, 2, "both value_info entries should be dropped");
        assert_eq!(counts.dims, 2, "the input and the output should both be pinned");
    }

    #[test]
    fn a_concrete_dimension_is_left_alone() {
        let mut dim = Vec::new();
        emit_varint(&mut dim, field::DIM_VALUE, 3);
        let shape = msg(&[(field::SHAPE_DIM, dim)]);
        let tensor = msg(&[(field::TENSOR_SHAPE, shape)]);
        let ty = msg(&[(field::TYPE_TENSOR, tensor)]);
        let vi = msg(&[(field::VALUE_INFO_TYPE, ty)]);
        let graph = msg(&[(field::GRAPH_INPUT, vi)]);
        let model = msg(&[(field::MODEL_GRAPH, graph)]);
        let (out, counts) = pin_batch(&model, 1).unwrap();
        assert_eq!(counts.dims, 0);
        assert_eq!(out, model, "a model with no symbols should come back identical");
    }

    #[test]
    fn fields_nobody_here_understands_survive_untouched() {
        // The whole argument for hand-rolling this: an ONNX feature this code
        // has never heard of must round-trip byte for byte.
        let mut exotic = Vec::new();
        emit_varint(&mut exotic, 999, 42);
        emit_len(&mut exotic, 998, b"opaque payload");
        write_varint(&mut exotic, (997 << 3) | WIRE_I64 as u64);
        exotic.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        write_varint(&mut exotic, (996 << 3) | WIRE_I32 as u64);
        exotic.extend_from_slice(&[9, 10, 11, 12]);

        let mut graph = msg(&[(field::GRAPH_INPUT, symbolic_input("b"))]);
        graph.extend_from_slice(&exotic);
        let mut model = msg(&[(field::MODEL_GRAPH, graph)]);
        model.extend_from_slice(&varint_msg(42, 7));

        let (out, _) = pin_batch(&model, 1).unwrap();
        // Everything exotic is still in there.
        assert!(out.windows(14).any(|w| w == b"opaque payload"));
        let reparsed = parse(&out).unwrap();
        assert!(reparsed.iter().any(|f| matches!(f, Field::Varint(42, 7))));
    }

    #[test]
    fn truncated_input_is_an_error_rather_than_a_panic() {
        // The bytes come off disk and may be anything -- a half-downloaded
        // file, an HTML error page saved with an .onnx name.
        let graph = msg(&[(field::GRAPH_INPUT, symbolic_input("batch_size"))]);
        let model = msg(&[(field::MODEL_GRAPH, graph)]);
        for cut in 1..model.len() {
            // Not every prefix is invalid -- some end on a field boundary --
            // but none may panic.
            let _ = pin_batch(&model[..cut], 1);
        }
        assert_eq!(pin_batch(&[0x0a, 0xff], 1).unwrap_err(), OnnxError::Truncated);
    }

    #[test]
    fn a_wire_type_onnx_does_not_use_is_refused() {
        // Group start/end, 3 and 4, deprecated since proto2 and never in ONNX.
        assert_eq!(pin_batch(&[(1 << 3) | 3], 1).unwrap_err(), OnnxError::WireType(3));
    }

    #[test]
    fn nonsense_bytes_do_not_panic() {
        for seed in 0..200u32 {
            let junk: Vec<u8> = (0..64).map(|i| ((seed * 31 + i * 17) % 256) as u8).collect();
            let _ = pin_batch(&junk, 1);
        }
    }

    #[test]
    fn varints_round_trip() {
        for v in [0u64, 1, 127, 128, 300, 16383, 16384, u32::MAX as u64, u64::MAX] {
            let mut b = Vec::new();
            write_varint(&mut b, v);
            let mut i = 0;
            assert_eq!(read_varint(&b, &mut i).unwrap(), v);
            assert_eq!(i, b.len());
        }
    }
}
