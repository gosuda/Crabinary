//! Running the five S1 Cargo commands through the compiler role (D51).

mod context;
mod message;
mod outcome;
mod receipts;
mod stream;

use std::ffi::OsString;
use std::process::Child;
use std::time::Instant;

use receipt::keys::Pin;

use context::Context;
use message::{PrepareError, Prepared};
use stream::StreamResult;

enum Attempt {
    Done(u8),
    Retry,
}

fn prepare_error(error: PrepareError) -> u8 {
    match error {
        PrepareError::Conflict => {
            eprintln!("error: cannot specify two kinds of `message-format` arguments");
            101
        }
        PrepareError::InvalidFormat => {
            eprintln!("error: invalid value for `--message-format`");
            101
        }
    }
}

fn resolve_context(
    args: &[OsString],
    policy: Option<&str>,
    pin: Pin,
    wrappers: Vec<String>,
    prepared: Prepared,
) -> Result<Context, u8> {
    let Some(policy) = context::resolve_policy(policy) else {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
        return Err(101);
    };
    context::build_context(args, prepared, policy, pin, wrappers).map_err(|_| {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
        101
    })
}

fn wait_child(child: &mut Child) -> Option<std::process::ExitStatus> {
    child.wait().ok()
}

fn live_authority_holds(
    context: &Context,
    artifacts: &[message::Artifact],
) -> Result<bool, receipts::ReceiptError> {
    let unit_keys = receipts::verify(
        artifacts,
        &context.unit_receipts,
        &context.profile,
        &context.policy,
    )?;
    Ok(receipts::used_grants_effective(
        context.pin,
        &context.unit_receipts,
        &unit_keys,
    ))
}

fn finish_running(
    context: &Context,
    child: &mut Child,
    stream: &StreamResult,
    start: Instant,
    last_attempt: bool,
) -> Attempt {
    if stream.invalid {
        let _ = child.kill();
        let _ = child.wait();
        return Attempt::Done(outcome::invalid_stream(context, outcome::elapsed_us(start)));
    }
    let Some(status) = wait_child(child) else {
        return Attempt::Done(outcome::effect_failure(context, outcome::elapsed_us(start)));
    };
    let elapsed = outcome::elapsed_us(start);
    let code = stream::status_code(status);
    if code == 0 && stream.finished != Some(true) {
        return Attempt::Done(outcome::invalid_stream(context, elapsed));
    }
    if code == 0 {
        match live_authority_holds(context, &stream.artifacts) {
            Ok(true) => {}
            Ok(false) if !last_attempt => return Attempt::Retry,
            Ok(false) => {
                return Attempt::Done(outcome::effect_failure(context, elapsed));
            }
            Err(error) => {
                return Attempt::Done(outcome::typed_failure(
                    context,
                    elapsed,
                    &error.diagnostic(),
                ));
            }
        }
    }
    if let Err(path) = outcome::write_command_receipt(context, elapsed) {
        return Attempt::Done(outcome::store_write_failure(context, elapsed, &path));
    }
    Attempt::Done(code)
}

fn run_attempt(
    args: &[OsString],
    policy: Option<&str>,
    pin: Pin,
    wrappers: Vec<String>,
    prepared: Prepared,
    last_attempt: bool,
) -> Attempt {
    let context = match resolve_context(args, policy, pin, wrappers, prepared) {
        Ok(context) => context,
        Err(code) => return Attempt::Done(code),
    };
    if let Err(path) = context::write_policy(&context.target_dir, &context.policy) {
        return Attempt::Done(outcome::store_write_failure(&context, 0, &path));
    }
    context::report_wrappers(&context.wrappers);
    let start = Instant::now();
    let Ok(mut child) = context::spawn_cargo(&context) else {
        return Attempt::Done(outcome::effect_failure(
            &context,
            outcome::elapsed_us(start),
        ));
    };
    let stream_result = if context.prepared.forward_protocol {
        stream::stream_child_forwarding(&mut child)
    } else {
        stream::stream_child_silent(&mut child)
    };
    let Ok(stream) = stream_result else {
        let _ = child.kill();
        let _ = child.wait();
        return Attempt::Done(outcome::effect_failure(
            &context,
            outcome::elapsed_us(start),
        ));
    };
    finish_running(&context, &mut child, &stream, start, last_attempt)
}

fn selected_policy(attempt: usize, policy: Option<&str>, pin: Pin) -> Option<String> {
    if attempt == 0
        && let Some(policy) = policy
    {
        return Some(policy.to_owned());
    }
    crate::policy_snapshot(pin)
}

/// Runs the requested Cargo command with `crab` as `RUSTC`.
pub fn run(args: &[OsString], policy: Option<&str>, pin: Pin) -> u8 {
    let wrappers = context::ignored_wrappers();
    let prepared = match message::prepare(args) {
        Ok(prepared) => prepared,
        Err(error) => return prepare_error(error),
    };
    for attempt in 0..2 {
        let selected = selected_policy(attempt, policy, pin);
        let result = run_attempt(
            args,
            selected.as_deref(),
            pin,
            wrappers.clone(),
            prepared.clone(),
            attempt == 1,
        );
        if let Attempt::Done(code) = result {
            return code;
        }
    }
    101
}
