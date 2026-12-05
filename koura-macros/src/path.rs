use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{Ident, Path};

fn resolve_named_crate(pkg_name: &str, lib_ident: &str) -> Option<TokenStream2> {
    match crate_name(pkg_name) {
        Ok(FoundCrate::Itself) => {
            // Integration tests, examples, and benches share CARGO_PKG_NAME with the library
            // but have a different CARGO_CRATE_NAME and must refer to the crate externally.
            if std::env::var("CARGO_CRATE_NAME").ok().as_deref() == Some(lib_ident) {
                Some(quote!(crate))
            } else {
                let ident = Ident::new(lib_ident, Span::call_site());
                Some(quote!(::#ident))
            }
        }
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            Some(quote!(::#ident))
        }
        Err(_) => None,
    }
}

pub(crate) fn resolve_crate_path(override_path: Option<&Path>) -> TokenStream2 {
    if let Some(path) = override_path {
        return quote!(#path);
    }
    if let Some(tokens) = resolve_named_crate("koura-core", "koura_core") {
        return tokens;
    }
    if let Some(tokens) = resolve_named_crate("koura", "koura") {
        return tokens;
    }
    quote!(crate)
}
