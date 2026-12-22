//! The menu of a message among search results. Phoenix builds it apart from the chat's, so without this its rows would
//! be about the message the mouse was over last in the chat.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::row::{self, Layout};
use crate::patches::locate::functions_referencing;
use crate::plugin_api::{context_menu, extensions};
use crate::utils::arguments;
use crate::utils::flow::{self, Holder};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const ARGUMENTS: usize = 7;

static MENU: AtomicUsize = AtomicUsize::new(0);

type Menu = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize) -> usize;

extern "C-unwind" fn menu(out: usize, message: usize, c: usize, d: usize, e: usize, f: usize, g: usize) -> usize {
    // SAFETY: the locator saw the builder read a message's fields off its second argument.
    if let Some(row) = unsafe { row::of(message as *const u8) } {
        let guild = if row.guild == 0 { u64::MAX } else { row.guild };
        extensions::record_hovered_message(row.message, row.channel, guild);
        context_menu::note_message_author(row.message, row.author);
    }
    // SAFETY: set before the entry is patched.
    let original: Menu = unsafe { std::mem::transmute(MENU.load(Ordering::Acquire)) };
    original(out, message, c, d, e, f, g)
}

fn locate(image: &Image, layout: &Layout) -> Result<usize, String> {
    let built: BTreeSet<usize> = image
        .functions_in_file(b"nav/menus/message_search.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let found: Vec<usize> = functions_referencing(image, b"COPY_ID_AUTHOR")
        .intersection(&built)
        .copied()
        .collect();
    let [target] = found[..] else {
        return Err(format!("search menu not unique ({} matches)", found.len()));
    };
    let (start, end) = image.function_bounds(target).ok_or("the search menu has no bounds")?;
    let mut missing = BTreeSet::from([layout.id as i64, layout.channel as i64, layout.author as i64]);
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Load { mem, size: 8, .. } = insn.op
            && let flow::Value::Loaded {
                from: Holder::Argument(1),
                offset,
                size: 8,
            } = state.load(mem, 0, 8)
        {
            missing.remove(&offset);
        }
        if missing.is_empty() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    if missing.is_empty() {
        Ok(target)
    } else {
        Err(format!("the search menu does not read a message's {missing:x?}"))
    }
}

pub(super) fn install(image: &Image) -> Result<String, String> {
    let layout = row::layout().ok_or("the fields of a message are not known")?;
    let target = locate(image, layout)?;
    arguments::forwards(image, target, ARGUMENTS).map_err(|refusal| refusal.describe("search menu"))?;
    // SAFETY: the detour forwards all the builder takes, and hands back what it returned.
    let hook = unsafe { Hook::install(target, menu as *const () as usize, &MENU) }?;
    std::mem::forget(hook);
    Ok(format!("at {:#x}", target - image.base))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::{Address, Pins};

    #[test]
    fn locates_the_search_menu() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let layout = row::locate(&image).expect(variable);
            let target = locate(&image, &layout).expect(variable);
            arguments::forwards(&image, target, ARGUMENTS)
                .unwrap_or_else(|refusal| panic!("{variable}: {}", refusal.describe("search menu")));
            Pins::open(&image, "chat_search_menu").pin("menu", Address(target - image.base));
        }
    }
}
