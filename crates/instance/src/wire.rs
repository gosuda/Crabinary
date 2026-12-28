//! A canonical binary codec: each value has exactly one encoding.
//!
//! Integers are little-endian at their fixed width, `bool` and `Option` use one
//! byte that is 0 or 1, sequences have a `u32` length and each enum variant has
//! one tag byte.

use crate::record::DecodeError;

/// A value with one byte form.
pub(crate) trait Wire: Sized {
    fn encode(&self, out: &mut Vec<u8>);
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError>;
}

/// The unread bytes.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes }
    }

    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], DecodeError> {
        let (head, rest) = self
            .bytes
            .split_at_checked(count)
            .ok_or(DecodeError::Truncated)?;
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (head, rest) = self
            .bytes
            .split_first_chunk::<N>()
            .ok_or(DecodeError::Truncated)?;
        self.bytes = rest;
        Ok(*head)
    }

    pub(crate) fn byte(&mut self) -> Result<u8, DecodeError> {
        self.array::<1>().map(|[byte]| byte)
    }

    /// Reads a sequence length. Each element has at least one byte, so a length
    /// above the unread count is truncated input.
    fn length(&mut self) -> Result<usize, DecodeError> {
        let length = u32::decode(self)?;
        usize::try_from(length)
            .ok()
            .filter(|length| *length <= self.bytes.len())
            .ok_or(DecodeError::Truncated)
    }

    pub(crate) fn finish(&self) -> Result<(), DecodeError> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Trailing)
        }
    }
}

/// Writes a sequence length. A table never holds 2^32 entries.
fn encode_length(length: usize, out: &mut Vec<u8>) {
    u32::try_from(length).unwrap_or(u32::MAX).encode(out);
}

macro_rules! wire_integer {
    ($($integer:ty),+) => {$(
        impl Wire for $integer {
            fn encode(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }

            fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
                reader.array().map(<$integer>::from_le_bytes)
            }
        }
    )+};
}

wire_integer!(u16, u32, u64, i64, u128);

impl Wire for bool {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::Tag),
        }
    }
}

impl<T: Wire> Wire for Box<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        T::encode(self, out);
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        T::decode(reader).map(Box::new)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        self.is_some().encode(out);
        if let Some(value) = self {
            value.encode(out);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        bool::decode(reader)?.then(|| T::decode(reader)).transpose()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_length(self.len(), out);
        for value in self {
            value.encode(out);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let length = reader.length()?;
        (0..length).map(|_| T::decode(reader)).collect()
    }
}

/// Raw bytes. `u8` has no `Wire` form, so this does not overlap `Vec<T>`.
impl Wire for Vec<u8> {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_length(self.len(), out);
        out.extend_from_slice(self);
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let length = reader.length()?;
        reader.take(length).map(<[u8]>::to_vec)
    }
}

impl Wire for String {
    fn encode(&self, out: &mut Vec<u8>) {
        encode_length(self.len(), out);
        out.extend_from_slice(self.as_bytes());
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let bytes = Vec::<u8>::decode(reader)?;
        String::from_utf8(bytes).map_err(|_| DecodeError::Utf8)
    }
}

/// Encodes a struct as its named fields in the listed order.
macro_rules! wire_struct {
    ($name:ident { $($field:ident),+ $(,)? }) => {
        impl $crate::wire::Wire for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                let $name { $($field),+ } = self;
                $($crate::wire::Wire::encode($field, out);)+
            }

            fn decode(
                reader: &mut $crate::wire::Reader<'_>,
            ) -> Result<Self, $crate::record::DecodeError> {
                Ok($name { $($field: $crate::wire::Wire::decode(reader)?),+ })
            }
        }
    };
}

/// Encodes a newtype as its one field.
macro_rules! wire_newtype {
    ($($name:ident),+) => {$(
        impl $crate::wire::Wire for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                $crate::wire::Wire::encode(&self.0, out);
            }

            fn decode(
                reader: &mut $crate::wire::Reader<'_>,
            ) -> Result<Self, $crate::record::DecodeError> {
                $crate::wire::Wire::decode(reader).map($name)
            }
        }
    )+};
}

/// Encodes an enum as its tag byte and the fields of the variant.
macro_rules! wire_enum {
    ($name:ident {
        $($tag:literal => $variant:ident $(($($item:ident),+))? $({$($field:ident),+})?),+ $(,)?
    }) => {
        impl $crate::wire::Wire for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                match self {
                    $($name::$variant $(($($item),+))? $({$($field),+})? => {
                        out.push($tag);
                        $($($crate::wire::Wire::encode($item, out);)+)?
                        $($($crate::wire::Wire::encode($field, out);)+)?
                    })+
                }
            }

            fn decode(
                reader: &mut $crate::wire::Reader<'_>,
            ) -> Result<Self, $crate::record::DecodeError> {
                match reader.byte()? {
                    $($tag => Ok($name::$variant
                        $(($({
                            let $item = $crate::wire::Wire::decode(reader)?;
                            $item
                        }),+))?
                        $({$($field: $crate::wire::Wire::decode(reader)?),+})?
                    ),)+
                    _ => Err($crate::record::DecodeError::Tag),
                }
            }
        }
    };
}

pub(crate) use {wire_enum, wire_newtype, wire_struct};
