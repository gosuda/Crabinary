//! Moves of a cast register whose byte count is narrower than its type.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};

use super::Lowerer;

impl Lowerer<'_> {
    /// Loads `bytes` bytes at `address` into a value of type `ty`.
    pub(super) fn load_exact(&mut self, ty: Type, bytes: u64, address: Value) -> Value {
        if bytes == u64::from(ty.bytes()) {
            return self.load_as(ty, address);
        }
        let mut acc = self.iconst(ty, 0);
        let mut done = 0;
        let mut shift = 0i64;
        while done < bytes {
            let chunk = chunk_bytes(bytes - done);
            let at = self.add_offset(address, done);
            let piece = self.load_chunk(ty, chunk, at);
            acc = self.combine_chunk(acc, piece, shift);
            done += chunk;
            shift += i64::from(chunk_type(chunk).bytes()) * 8;
        }
        acc
    }

    /// Stores the low `bytes` bytes of `value` at `address`.
    pub(super) fn store_exact(&mut self, address: Value, value: Value, bytes: u64) {
        if bytes == u64::from(self.type_of(value).bytes()) {
            self.store_at(address, value);
            return;
        }
        let mut done = 0;
        let mut shift = 0i64;
        while done < bytes {
            let chunk = chunk_bytes(bytes - done);
            let at = self.add_offset(address, done);
            self.store_chunk(at, value, chunk, shift);
            done += chunk;
            shift += i64::from(chunk_type(chunk).bytes()) * 8;
        }
    }

    fn load_chunk(&mut self, ty: Type, chunk: u64, at: Value) -> Value {
        let narrow = chunk_type(chunk);
        let piece = self.load_as(narrow, at);
        if narrow == ty {
            piece
        } else {
            self.builder.ins().uextend(ty, piece)
        }
    }

    fn combine_chunk(&mut self, acc: Value, piece: Value, shift: i64) -> Value {
        let piece = if shift > 0 {
            self.builder.ins().ishl_imm_u(piece, shift)
        } else {
            piece
        };
        self.builder.ins().bor(acc, piece)
    }

    fn store_chunk(&mut self, at: Value, value: Value, chunk: u64, shift: i64) {
        let piece = if shift > 0 {
            self.builder.ins().ushr_imm_u(value, shift)
        } else {
            value
        };
        let piece = self.builder.ins().ireduce(chunk_type(chunk), piece);
        self.store_at(at, piece);
    }
}

/// The widest power-of-two chunk that does not overrun `rest` bytes.
fn chunk_bytes(rest: u64) -> u64 {
    match rest {
        1 => 1,
        2 | 3 => 2,
        _ => 4,
    }
}

/// The integer type that holds `bytes` bytes.
fn chunk_type(bytes: u64) -> Type {
    match bytes {
        1 => types::I8,
        2 => types::I16,
        4 => types::I32,
        _ => types::I64,
    }
}
