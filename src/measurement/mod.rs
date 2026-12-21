//! Stage 0 measurement engine for statistics, physical storage, CPU time, workloads, and edits (`SPEC.md` 9).

mod edits;
mod resources;
mod stats;
mod workloads;

pub use edits::{
    EDIT_SEQUENCE_LEN, EditKind, EditRequestKind, ProjectArchetype, ScheduledEdit,
    generate_edit_sequence,
};
pub use resources::{
    CpuTime, ProcStatSample, PythonProbe, StorageReport, StorageSnapshot, StorageTracker,
    measure_storage, parse_proc_stat_ticks, physical_storage_bytes, probe_cpython,
    process_tree_cpu_time, self_cpu_time,
};
pub use stats::{
    BOOTSTRAP_RESAMPLES, BreakEvenInput, ConfidenceInterval, MIN_CLEAN_BUILDS, MIN_CORE_RUNS,
    MIN_P95_OBSERVATIONS, P95Ratio, PairedObservation, break_even_runs, geometric_mean_ratios,
    median, p95, paired_p95_ratio_ci95, paired_ratio_ci95,
};
pub use workloads::{
    BYTE_PARSER_PYTHON_SOURCE, BYTE_PARSER_RUST_SOURCE, ByteParserOutcome,
    ITERATOR_PIPELINE_PYTHON_SOURCE, ITERATOR_PIPELINE_RUST_SOURCE, IteratorOutcome,
    ORDER_BOOK_LEVELS, ORDER_BOOK_PYTHON_SOURCE, ORDER_BOOK_RUST_SOURCE, OrderBookEvent,
    OrderBookOutcome, OrderSide, WorkloadKind, format_byte_parser_outcome, format_iterator_input,
    format_iterator_outcome, format_order_book_events, format_order_book_outcome,
    generate_byte_parser_input, generate_iterator_input, generate_order_book_events,
    parse_iterator_input, parse_order_book_events, run_byte_parser, run_iterator_pipeline,
    run_order_book,
};
