use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{
    Error, ItemFn, LitInt, Path, Token,
    parse::{Parse, ParseStream},
};

use crate::path::resolve_crate_path;

struct TlvArgs {
    tag: u16,
    crate_path: Option<Path>,
}

impl Parse for TlvArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let tlv_tag_lit: LitInt = input.parse()?;
        let tag = tlv_tag_lit.base10_parse::<u16>().map_err(|_| {
            Error::new_spanned(
                &tlv_tag_lit,
                "`tlv` attribute expects a `u16` integer literal",
            )
        })?;
        let mut crate_path = None;
        while !input.is_empty() {
            let _ = input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let _ = input.parse::<Token![crate]>()?;
            let _ = input.parse::<Token![=]>()?;
            let path: Path = input.parse()?;
            if crate_path.replace(path).is_some() {
                return Err(input.error("duplicate `crate` argument"));
            }
        }
        Ok(Self { tag, crate_path })
    }
}

pub(crate) fn expand_tlv(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream2> {
    let args: TlvArgs = syn::parse(attr)?;
    let ast: ItemFn = syn::parse(item)?;
    let krate = resolve_crate_path(args.crate_path.as_ref());
    Ok(expand_tlv_fn(&ast, args.tag, &krate))
}

fn expand_tlv_fn(ast: &ItemFn, tlv_tag: u16, krate: &TokenStream2) -> TokenStream2 {
    let vis = &ast.vis;
    let sig = &ast.sig;
    let block = &ast.block;

    quote! {
        #vis #sig {
            self.writer.write_u16(#tlv_tag);
            self.count += 1;
            self.writer.write_with_prefix(#krate::utils::binary::Prefix::U16, false, |writer| #block);
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use quote::quote;
    use syn::{ItemFn, parse_quote, parse2};

    use super::{TlvArgs, expand_tlv_fn};
    use crate::path::resolve_crate_path;

    #[test]
    fn parses_u16_tag_and_optional_crate() {
        let args: TlvArgs = parse2(quote!(4660)).unwrap();
        assert_eq!(args.tag, 4660);
        assert!(args.crate_path.is_none());

        let args_with_crate: TlvArgs = parse2(quote!(0x0018, crate = my_core)).unwrap();
        assert_eq!(args_with_crate.tag, 0x0018);
        assert!(args_with_crate.crate_path.is_some());
    }

    #[test]
    fn rejects_non_u16_tag() {
        let err = match parse2::<TlvArgs>(quote!(70000)) {
            Ok(_) => panic!("expected u16 parsing to fail"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("expects a `u16` integer literal"));
    }

    #[test]
    fn tlv_expansion_wraps_original_body_and_resolves_crate_path() {
        let input_fn: ItemFn = parse_quote! {
            pub fn build(self, value: u32) -> Self {
                writer.write_u32(value);
            }
        };
        let args: TlvArgs = parse2(quote!(12, crate = custom_core)).unwrap();
        let krate = resolve_crate_path(args.crate_path.as_ref());

        let expanded = expand_tlv_fn(&input_fn, args.tag, &krate).to_string();
        assert!(expanded.contains("pub fn build"));
        assert!(expanded.contains("value : u32"));
        assert!(expanded.contains("-> Self"));
        assert!(expanded.contains("write_u16"));
        assert!(expanded.contains("12"));
        assert!(expanded.contains("count += 1"));
        assert!(expanded.contains("write_with_prefix"));
        assert!(expanded.contains("custom_core :: utils :: binary :: Prefix :: U16"));
        assert!(expanded.contains("write_u32"));
    }
}
