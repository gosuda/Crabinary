use proc_macro::TokenStream;

#[proc_macro]
pub fn make(_input: TokenStream) -> TokenStream {
    // SAFETY: a no-op asm instruction has no memory or register preconditions.
    unsafe {
        std::arch::asm!("nop");
    }
    TokenStream::new()
}
