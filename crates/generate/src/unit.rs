//! Streaming generation of the instances of one compilation unit.

use instance::abi::AbiRecords;
use instance::key::Options;
use instance::record::InstanceBody;

use crate::lower::{DebugUnit, Lowered, unsupported};
use crate::{CodeRecord, Generator};

/// One compilation unit with distinct function sections and a shared line program.
pub struct Unit {
    options: Options,
    parts: Option<Parts>,
}

#[derive(Default)]
struct Parts {
    record: Option<CodeRecord>,
    debug: DebugUnit,
}

impl Unit {
    /// Starts an empty unit. Each instance must have the same object format.
    #[must_use]
    pub fn new(options: Options) -> Self {
        Self {
            options,
            parts: Some(Parts::default()),
        }
    }

    /// Lowers the next verified instance without retaining its body.
    ///
    /// # Errors
    ///
    /// A lowering or format mismatch invalidates the entire unit.
    pub fn push(
        &mut self,
        generator: &mut Generator,
        body: &InstanceBody,
        abis: AbiRecords,
    ) -> Lowered<()> {
        let mut parts = self.parts.take().ok_or_else(unsupported)?;
        let group = self.options.debug_lines.then_some(&mut parts.debug);
        let item = generator.generate_part(body, abis, self.options, group)?;
        let symbol = if let Some(record) = &mut parts.record {
            record.append_instance(item).ok_or_else(unsupported)?
        } else {
            parts.record = Some(item);
            0
        };
        parts.debug.bind(symbol);
        self.parts = Some(parts);
        Ok(())
    }

    /// Finishes the unit, resolving its line sequences to the final code symbols.
    ///
    /// # Errors
    ///
    /// Refuses an empty or invalid unit or unrepresentable debug information.
    pub fn finish(self) -> Lowered<CodeRecord> {
        let parts = self.parts.ok_or_else(unsupported)?;
        let mut record = parts.record.ok_or_else(unsupported)?;
        record.finish_debug(parts.debug)?;
        Ok(record)
    }
}

#[cfg(test)]
pub(crate) fn generate_many(
    items: Vec<(InstanceBody, AbiRecords)>,
    options: Options,
) -> Lowered<CodeRecord> {
    let mut unit = Unit::new(options);
    let mut generator = Generator::default();
    for (body, abis) in items {
        unit.push(&mut generator, &body, abis)?;
    }
    unit.finish()
}
