//! Java NBT over the protocol codec. The format itself lives in [`mccore::nbt`] (shared with the
//! structure files of the tool layer); this module reads and writes it at a [`Reader`] /
//! [`Writer`] position and maps its errors to the codec's.

use crate::codec::{Error, Reader, Result, Writer};

pub use mccore::nbt::{
    MAX_DEPTH, TAG_BYTE, TAG_BYTE_ARRAY, TAG_COMPOUND, TAG_DOUBLE, TAG_END, TAG_FLOAT, TAG_INT,
    TAG_INT_ARRAY, TAG_LIST, TAG_LONG, TAG_LONG_ARRAY, TAG_SHORT, TAG_STRING, Value, decode_mutf8,
    encode_mutf8,
};

fn map(e: mccore::nbt::Error) -> Error {
    match e {
        mccore::nbt::Error::Eof { needed, remaining } => Error::Eof { needed, remaining },
        mccore::nbt::Error::NegativeLength(n) => Error::NegativeLength(n),
        mccore::nbt::Error::InvalidUtf8 => Error::InvalidUtf8,
        mccore::nbt::Error::Invalid(s) => Error::Invalid(s),
    }
}

/// Read a network NBT value: tag type then payload, no root name. `TAG_END` yields
/// [`Value::End`].
pub fn read_network(r: &mut Reader<'_>) -> Result<Value> {
    let (v, used) = mccore::nbt::read_network(r.rest()).map_err(map)?;
    r.skip(used)?;
    Ok(v)
}

/// Skip a network NBT value.
pub fn skip_network(r: &mut Reader<'_>) -> Result<()> {
    read_network(r).map(|_| ())
}

pub fn write_network(w: &mut Writer, v: &Value) {
    let mut b = Vec::new();
    mccore::nbt::write_network(&mut b, v);
    w.bytes(&b);
}

/// Read a classic named root: tag type, name, payload.
pub fn read_named(r: &mut Reader<'_>) -> Result<(String, Value)> {
    let (name, v, used) = mccore::nbt::read_named(r.rest()).map_err(map)?;
    r.skip(used)?;
    Ok((name, v))
}

pub fn write_named(w: &mut Writer, name: &str, v: &Value) {
    let mut b = Vec::new();
    mccore::nbt::write_named(&mut b, name, v);
    w.bytes(&b);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_at_the_codec_position() {
        let v = Value::Compound(vec![("x".into(), Value::String("y".into()))]);
        let mut w = Writer::new();
        w.u8(7);
        write_network(&mut w, &v);
        write_named(&mut w, "root", &Value::Int(5));
        w.u8(9);
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.u8().unwrap(), 7);
        assert_eq!(read_network(&mut r).unwrap(), v);
        assert_eq!(read_named(&mut r).unwrap(), ("root".into(), Value::Int(5)));
        assert_eq!(r.u8().unwrap(), 9);
        r.finish().unwrap();
        // Errors map to the codec's and leave nothing half-read.
        let mut r = Reader::new(&[TAG_INT, 0, 0]);
        assert!(matches!(read_network(&mut r), Err(Error::Eof { .. })));
        assert!(matches!(
            read_network(&mut Reader::new(&[13])),
            Err(Error::Invalid(_))
        ));
    }
}
