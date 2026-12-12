use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::{
    Item, ItemStruct, LitInt, LitStr, Path, Token,
    parse::{Parse, ParseStream},
};

use crate::path::resolve_crate_path;

mod kw {
    syn::custom_keyword!(account_type);
}

struct CommandArgs {
    command: LitStr,
    crate_path: Option<Path>,
}

impl Parse for CommandArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let command: LitStr = input.parse()?;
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
        Ok(Self {
            command,
            crate_path,
        })
    }
}

pub(crate) fn expand_command(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream2> {
    let args: CommandArgs = syn::parse(attr)?;
    let input_item: Item = syn::parse(item)?;
    let krate = resolve_crate_path(args.crate_path.as_ref());
    expand_command_tokens(&input_item, &args.command, &krate)
}

fn expand_command_tokens(
    input_item: &Item,
    cmd_lit: &LitStr,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let command_impl = expand_command_impl(input_item, cmd_lit, krate)?;

    let expand = quote! {
        #input_item

        #command_impl
    };
    Ok(expand)
}

struct OidbCommandArgs {
    command: u32,
    sub_command: u32,
    account_type: Option<u32>,
    crate_path: Option<Path>,
}

impl Parse for OidbCommandArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let command_lit: LitInt = input.parse()?;
        let _ = input.parse::<Token![,]>()?;
        let sub_command_lit: LitInt = input.parse()?;
        let mut account_type = None;
        let mut crate_path = None;

        while !input.is_empty() {
            let _ = input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            if input.peek(kw::account_type) {
                let _ = input.parse::<kw::account_type>()?;
                let _ = input.parse::<Token![=]>()?;
                let value: LitInt = input.parse()?;
                if account_type.replace(value.base10_parse()?).is_some() {
                    return Err(input.error("duplicate `account_type` argument"));
                }
            } else if input.peek(Token![crate]) {
                let _ = input.parse::<Token![crate]>()?;
                let _ = input.parse::<Token![=]>()?;
                let path: Path = input.parse()?;
                if crate_path.replace(path).is_some() {
                    return Err(input.error("duplicate `crate` argument"));
                }
            } else {
                return Err(input.error("expected `account_type = ...` or `crate = ...`"));
            }
        }

        Ok(Self {
            command: command_lit.base10_parse()?,
            sub_command: sub_command_lit.base10_parse()?,
            account_type,
            crate_path,
        })
    }
}

pub(crate) fn expand_oidb_command(
    attr: TokenStream,
    item: TokenStream,
) -> syn::Result<TokenStream2> {
    let oidb_command_args: OidbCommandArgs = syn::parse(attr)?;
    let input_struct: ItemStruct = syn::parse(item)?;
    let krate = resolve_crate_path(oidb_command_args.crate_path.as_ref());
    expand_oidb_command_tokens(&input_struct, &oidb_command_args, &krate)
}

fn expand_oidb_command_tokens(
    input_struct: &ItemStruct,
    oidb_command_args: &OidbCommandArgs,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let command = format!(
        "OidbSvcTrpcTcp.{:#x}_{}",
        oidb_command_args.command, oidb_command_args.sub_command
    );
    let cmd_lit = LitStr::new(command.as_str(), Span::call_site());
    let struct_name = &input_struct.ident;
    let (impl_generics, ty_generics, where_clause) = input_struct.generics.split_for_impl();

    let command_val = oidb_command_args.command;
    let sub_command_val = oidb_command_args.sub_command;
    let account_type_impl = match oidb_command_args.account_type {
        Some(value) => quote! { const ACCOUNT_TYPE: u32 = #value; },
        None => quote! {},
    };

    let command_impl = expand_command_impl(&Item::Struct(input_struct.clone()), &cmd_lit, krate)?;

    let expand = quote! {
        #input_struct

        #command_impl

        impl #impl_generics #krate::service::OidbCommandMarker for #struct_name #ty_generics #where_clause {
            const COMMAND: u32 = #command_val;
            const SERVICE: u32 = #sub_command_val;
            #account_type_impl
        }
    };
    Ok(expand)
}

fn expand_command_impl(
    input_item: &Item,
    cmd_lit: &LitStr,
    krate: &TokenStream2,
) -> syn::Result<TokenStream2> {
    let (name, generics) = match input_item {
        Item::Struct(item) => (&item.ident, &item.generics),
        Item::Enum(item) => (&item.ident, &item.generics),
        _ => {
            return Err(syn::Error::new_spanned(
                input_item,
                "command can only be applied to struct or enum",
            ));
        }
    };
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    let expand = quote! {
        impl #impl_generics #krate::service::CommandMarker
            for #name #ty_generics #where_clause {
            const COMMAND: &'static str = #cmd_lit;
        }
    };
    Ok(expand)
}

#[cfg(test)]
mod tests {
    use quote::quote;
    use syn::{Item, ItemStruct, LitStr, parse_quote, parse2};

    use super::{
        CommandArgs, OidbCommandArgs, expand_command_impl, expand_command_tokens,
        expand_oidb_command_tokens,
    };
    use crate::path::resolve_crate_path;

    #[test]
    fn command_impl_preserves_generics_and_where_clause() {
        let input_struct: Item = parse_quote! {
            pub struct FetchEvent<T>
            where
                T: Clone,
            {
                value: T,
            }
        };
        let cmd_lit: LitStr = parse_quote!("MessageSvc.PbGetMsg");
        let krate = quote!(::koura_core);

        let expanded = expand_command_impl(&input_struct, &cmd_lit, &krate)
            .unwrap()
            .to_string();
        assert!(
            expanded.contains(
                "impl < T > :: koura_core :: service :: CommandMarker for FetchEvent < T >"
            )
        );
        assert!(expanded.contains("where T : Clone"));
        assert!(expanded.contains("MessageSvc.PbGetMsg"));
    }

    #[test]
    fn command_tokens_support_crate_override() {
        let input_struct: Item = parse_quote! {
            pub struct GetMsg;
        };
        let args: CommandArgs = parse2(quote!("MessageSvc.GetMsg", crate = my_core)).unwrap();
        let krate = resolve_crate_path(args.crate_path.as_ref());

        let expanded = expand_command_tokens(&input_struct, &args.command, &krate)
            .unwrap()
            .to_string();
        assert!(expanded.contains("pub struct GetMsg ;"));
        assert!(expanded.contains("my_core :: service :: CommandMarker"));
        assert!(expanded.contains("MessageSvc.GetMsg"));
    }

    #[test]
    fn oidb_command_args_parse_two_integers() {
        let args: OidbCommandArgs = parse2(quote!(4660, 1)).unwrap();
        assert_eq!(args.command, 4660);
        assert_eq!(args.sub_command, 1);
        assert_eq!(args.account_type, None);
        assert!(args.crate_path.is_none());
    }

    #[test]
    fn oidb_command_args_parse_account_type_and_crate_override() {
        let args: OidbCommandArgs =
            parse2(quote!(0x1234, 1, account_type = 2, crate = custom::core)).unwrap();
        assert_eq!(args.command, 4660);
        assert_eq!(args.sub_command, 1);
        assert_eq!(args.account_type, Some(2));
        assert!(args.crate_path.is_some());
    }

    #[test]
    fn oidb_command_tokens_generate_marker_impls() {
        let input_struct: ItemStruct = parse_quote! {
            pub struct OidbFetch;
        };
        let args: OidbCommandArgs = parse2(quote!(4660, 7, crate = my_koura)).unwrap();
        let krate = resolve_crate_path(args.crate_path.as_ref());

        let expanded = expand_oidb_command_tokens(&input_struct, &args, &krate)
            .unwrap()
            .to_string();
        assert!(expanded.contains("OidbSvcTrpcTcp.0x1234_7"));
        assert!(expanded.contains("my_koura :: service :: CommandMarker"));
        assert!(expanded.contains("my_koura :: service :: OidbCommandMarker"));
        assert!(expanded.contains("const COMMAND : u32 = 4660"));
        assert!(expanded.contains("const SERVICE : u32 = 7"));
        assert!(!expanded.contains("const ACCOUNT_TYPE"));
    }

    #[test]
    fn oidb_command_tokens_generate_account_type_override() {
        let input_struct: ItemStruct = parse_quote! {
            pub struct OidbFetch;
        };
        let args: OidbCommandArgs = parse2(quote!(4660, 7, account_type = 1)).unwrap();
        let krate = quote!(crate);

        let expanded = expand_oidb_command_tokens(&input_struct, &args, &krate)
            .unwrap()
            .to_string();
        assert!(expanded.contains("const ACCOUNT_TYPE : u32 = 1"));
    }
}
