mod command;
mod path;
mod tlv;

use proc_macro::TokenStream;
use syn::Error;

/// 自动写入tlv tag，使用writer可以写入其他数据
///
/// 支持可选 `crate = path` 参数覆盖底层 crate 路径。
#[proc_macro_attribute]
pub fn tlv(attr: TokenStream, item: TokenStream) -> TokenStream {
    tlv::expand_tlv(attr, item)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// SSO command marker: `#[command("Cmd.Name")]` 或 `#[command("Cmd.Name", crate = my_core)]`.
#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    command::expand_command(attr, item)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// OIDB command marker: `#[oidb_command(command, service, account_type = 1, crate = my_core)]`.
/// `account_type` 和 `crate` 均为可选参数。
#[proc_macro_attribute]
pub fn oidb_command(attr: TokenStream, item: TokenStream) -> TokenStream {
    command::expand_oidb_command(attr, item)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}
