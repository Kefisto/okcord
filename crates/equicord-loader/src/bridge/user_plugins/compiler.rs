use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{CatchResultExt, CaughtError, Context, Function, Object, Runtime};

use super::Files;

const LIMIT: Duration = Duration::from_secs(10);
const MEMORY: usize = 256 << 20;
const STACK: usize = 1 << 20;

/// `plugins/userPlugins/compile.ts` in a runtime of its own. No host function is given to it, so the
/// plugin it evaluates to read the manifest reaches nothing.
pub(super) struct Compiler {
    context: Context,
    deadline: Rc<Cell<Instant>>,
}

fn reason(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Exception(exception) => exception.message().unwrap_or_default(),
        err => err.to_string(),
    }
}

impl Compiler {
    pub(super) fn new(code: &str) -> Result<Compiler, String> {
        let runtime = Runtime::new().map_err(|err| err.to_string())?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(STACK);
        let deadline = Rc::new(Cell::new(Instant::now() + LIMIT));
        let state = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > state.get())));
        let context = Context::full(&runtime).map_err(|err| err.to_string())?;
        context.with(|ctx| ctx.eval::<(), _>(code).catch(&ctx).map_err(reason))?;
        Ok(Compiler { context, deadline })
    }

    pub(super) fn compile(&self, files: &Files) -> Result<String, String> {
        self.deadline.set(Instant::now() + LIMIT);
        self.context.with(|ctx| {
            let run = || {
                let table = Object::new(ctx.clone())?;
                for (path, text) in files {
                    table.set(path, text)?;
                }
                ctx.eval::<Function, _>("compiler.compile")?.call((table,))
            };
            run().catch(&ctx).map_err(reason)
        })
    }
}
