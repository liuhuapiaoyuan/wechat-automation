//! Minimal protobuf (proto3) wire-format codec.
//!
//! WeChat's OCR bridge speaks protobuf over a mojo message pipe. The project
//! rule is "no external crates", so this is a hand written implementation of
//! the small subset of the wire format the OCR messages use:
//!
//! * varint (int32 / int64 / uint32 / uint64 / bool / enum)
//! * length-delimited (string / bytes / embedded message)
//! * fixed32 (float)
//!
//! Decoding is callback based: decode_message walks the fields and hands each
//! one to a closure, which keeps message structs simple and avoids
//! allocating intermediate trees.

/// Wire type for varints.
pub const WIRE_VARINT: u8 = 0;
/// Wire type for 64-bit fixed values (unused by the OCR messages).
pub const WIRE_FIXED64: u8 = 1;
/// Wire type for length-delimited values (string / bytes / message).
pub const WIRE_LEN: u8 = 2;
/// Wire type for 32-bit fixed values (float).
pub const WIRE_FIXED32: u8 = 5;

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Builds one protobuf message.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer { buf: Vec::new() }
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Base-128 varint.
    pub fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.buf.push((value as u8) | 0x80);
            value >>= 7;
        }
        self.buf.push(value as u8);
    }

    /// Field key: (field_number << 3) | wire_type.
    pub fn tag(&mut self, field: u32, wire: u8) {
        self.varint(((field as u64) << 3) | (wire as u64));
    }

    pub fn uint64(&mut self, field: u32, value: u64) {
        self.tag(field, WIRE_VARINT);
        self.varint(value);
    }

    pub fn int32(&mut self, field: u32, value: i32) {
        // Negative int32 is sign-extended to 64 bits on the wire.
        self.uint64(field, value as i64 as u64);
    }

    pub fn bool(&mut self, field: u32, value: bool) {
        self.uint64(field, if value { 1 } else { 0 });
    }

    pub fn float(&mut self, field: u32, value: f32) {
        self.tag(field, WIRE_FIXED32);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn bytes(&mut self, field: u32, value: &[u8]) {
        self.tag(field, WIRE_LEN);
        self.varint(value.len() as u64);
        self.buf.extend_from_slice(value);
    }

    pub fn string(&mut self, field: u32, value: &str) {
        self.bytes(field, value.as_bytes());
    }

    /// Writes an embedded message with length-prefixed framing.
    pub fn message<F>(&mut self, field: u32, build: F)
    where
        F: FnOnce(&mut Writer),
    {
        let mut inner = Writer::new();
        build(&mut inner);
        self.bytes(field, &inner.buf);
    }
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

/// One decoded field value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value<'a> {
    Varint(u64),
    Fixed64(u64),
    Bytes(&'a [u8]),
    Fixed32(u32),
}

impl<'a> Value<'a> {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Varint(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        self.as_u64().map(|value| value as u32 as i32)
    }

    pub fn as_bool(&self) -> Option<bool> {
        self.as_u64().map(|value| value != 0)
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Value::Fixed32(value) => Some(f32::from_bits(*value)),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&'a [u8]> {
        match self {
            Value::Bytes(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&'a str> {
        self.as_bytes()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut value: u64 = 0;
        let mut shift = 0u32;
        loop {
            if self.pos >= self.buf.len() {
                return Err("protobuf varint 被截断".to_string());
            }
            let byte = self.buf[self.pos];
            self.pos += 1;
            if shift >= 64 {
                return Err("protobuf varint 溢出".to_string());
            }
            value |= ((byte & 0x7F) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if self.pos + len > self.buf.len() {
            return Err(format!(
                "protobuf 长度字段越界: 需要 {} 字节, 剩余 {}",
                len,
                self.buf.len() - self.pos
            ));
        }
        let slice = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn next_value(&mut self) -> Result<Option<(u32, Value<'a>)>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        let key = self.varint()?;
        let field = (key >> 3) as u32;
        let wire = (key & 0x07) as u8;
        if field == 0 {
            return Err("protobuf 字段号不能为 0".to_string());
        }
        let value = match wire {
            WIRE_VARINT => Value::Varint(self.varint()?),
            WIRE_FIXED64 => {
                let raw = self.take(8)?;
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(raw);
                Value::Fixed64(u64::from_le_bytes(bytes))
            }
            WIRE_LEN => {
                let len = self.varint()? as usize;
                Value::Bytes(self.take(len)?)
            }
            WIRE_FIXED32 => {
                let raw = self.take(4)?;
                let mut bytes = [0u8; 4];
                bytes.copy_from_slice(raw);
                Value::Fixed32(u32::from_le_bytes(bytes))
            }
            other => return Err(format!("不支持的 protobuf wire type: {}", other)),
        };
        Ok(Some((field, value)))
    }
}

/// Walks every field of the given buffer, calling each(field_number, value).
///
/// Unknown fields are handed to the closure too: callers ignore the ones they
/// do not know, which matches protobuf forward compatibility.
pub fn decode_message<F>(data: &[u8], mut each: F) -> Result<(), String>
where
    F: for<'a> FnMut(u32, Value<'a>) -> Result<(), String>,
{
    let mut reader = Reader::new(data);
    while let Some((field, value)) = reader.next_value()? {
        each(field, value)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_encodes_boundaries() {
        let mut writer = Writer::new();
        writer.varint(0);
        writer.varint(1);
        writer.varint(300);
        writer.varint(u64::MAX);
        let bytes = writer.into_vec();
        assert_eq!(&bytes[..2], &[0x00, 0x01]);
        // 300 is 0xAC 0x02.
        assert_eq!(&bytes[2..4], &[0xAC, 0x02]);
        assert_eq!(bytes.len(), 2 + 2 + 10);
    }

    #[test]
    fn message_round_trips() {
        let mut writer = Writer::new();
        writer.uint64(1, 42);
        writer.string(2, "C:\\\\tmp\\\\图片.png");
        writer.message(6, |inner| {
            inner.bool(1, true);
            inner.bool(2, true);
            inner.bool(3, false);
        });
        let bytes = writer.into_vec();

        let mut task_id = 0u64;
        let mut path = String::new();
        let mut rt = (false, false, false);
        decode_message(&bytes, |field, value| {
            match field {
                1 => task_id = value.as_u64().unwrap_or(0),
                2 => path = value.as_str().unwrap_or("").to_string(),
                6 => {
                    decode_message(value.as_bytes().unwrap(), |inner_field, inner_value| {
                        match inner_field {
                            1 => rt.0 = inner_value.as_bool().unwrap_or(false),
                            2 => rt.1 = inner_value.as_bool().unwrap_or(false),
                            3 => rt.2 = inner_value.as_bool().unwrap_or(false),
                            _ => {}
                        }
                        Ok(())
                    })?;
                }
                _ => {}
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(task_id, 42);
        assert_eq!(path, "C:\\\\tmp\\\\图片.png");
        assert_eq!(rt, (true, true, false));
    }

    #[test]
    fn negative_int32_uses_ten_bytes() {
        let mut writer = Writer::new();
        writer.int32(2, -1);
        let bytes = writer.into_vec();
        // tag (1 byte) + 10 byte varint.
        assert_eq!(bytes.len(), 11);

        let mut value = 0i32;
        decode_message(&bytes, |field, field_value| {
            if field == 2 {
                value = field_value.as_i32().unwrap_or(0);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(value, -1);
    }

    #[test]
    fn float_and_bytes_round_trip() {
        let mut writer = Writer::new();
        writer.float(3, 0.5);
        writer.bytes(4, &[1, 2, 3]);
        let bytes = writer.into_vec();
        let mut rate = 0.0f32;
        let mut payload: Vec<u8> = Vec::new();
        decode_message(&bytes, |field, value| {
            match field {
                3 => rate = value.as_f32().unwrap_or(0.0),
                4 => payload = value.as_bytes().unwrap_or(&[]).to_vec(),
                _ => {}
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(rate, 0.5);
        assert_eq!(payload, vec![1, 2, 3]);
    }

    #[test]
    fn truncated_input_is_rejected() {
        let bytes = [0x0A, 0x05, b'a'];
        let error = decode_message(&bytes, |_, _| Ok(())).unwrap_err();
        assert!(error.contains("越界"), "unexpected error: {}", error);
    }

    #[test]
    fn empty_message_decodes_to_nothing() {
        let mut count = 0;
        decode_message(&[], |_, _| {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 0);
    }
}
