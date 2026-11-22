use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, Error, Fields, Ident, LitStr, Type, Variant, Visibility,
    parse::{Parse, ParseStream},
    parse2,
};

struct BitFlagsInput {
    vis: Visibility,
    attrs: Vec<Attribute>,
    name: Ident,
    bits: Type,
    variants: Vec<Variant>,
}

impl Parse for BitFlagsInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        let vis: Visibility = input.parse()?;
        input.parse::<syn::Token![enum]>()?;
        let name: Ident = input.parse()?;
        input.parse::<syn::Token![:]>()?;
        let bits: Type = input.parse()?;
        let content;
        syn::braced!(content in input);
        let variants = content.parse_terminated(Variant::parse, syn::Token![,])?;
        Ok(Self {
            vis,
            attrs,
            name,
            bits,
            variants: variants.into_iter().collect(),
        })
    }
}

fn get_name(attrs: &[Attribute]) -> Result<Option<String>, Error> {
    for attr in attrs {
        if attr.path().is_ident("name") {
            let lit: LitStr = attr.parse_args()?;
            return Ok(Some(lit.value()));
        }
    }
    Ok(None)
}

pub fn generate_bitflags(input: TokenStream) -> TokenStream {
    let input = match parse2::<BitFlagsInput>(input) {
        Ok(i) => i,
        Err(e) => return e.into_compile_error(),
    };
    let name = &input.name;
    let bits = &input.bits;
    let attrs = &input.attrs;
    let vis = &input.vis;

    if input
        .variants
        .iter()
        .any(|v| !matches!(v.fields, Fields::Unit))
    {
        return Error::new(name.span(), "bitflags requires unit variants only")
            .into_compile_error();
    }

    let mut names = Vec::new();
    for variant in input.variants.iter() {
        match get_name(&variant.attrs) {
            Ok(v) => names.push(v.unwrap_or_else(|| variant.ident.to_string().to_lowercase())),
            Err(e) => return e.into_compile_error(),
        }
    }

    let variant_idents: Vec<&Ident> = input.variants.iter().map(|v| &v.ident).collect();
    let discriminants: Vec<TokenStream> = (0..input.variants.len())
        .map(|i| quote! { 1 << #i })
        .collect();

    let parse_arms = variant_idents
        .iter()
        .zip(names.iter())
        .map(|(ident, lit)| quote! { #lit => Some(Self::#ident), });

    let flags_name = Ident::new(&format!("{}Flags", name), name.span());

    quote! {
        #(#attrs)*
        #[repr(#bits)]
        #vis enum #name {
            #(#variant_idents = #discriminants,)*
        }

        impl #name {
            pub const ALL: #bits = #(Self::#variant_idents as #bits)|*;

            pub const ALL_VARIANTS: &'static [Self] = &[#(Self::#variant_idents),*];

            #[inline(always)]
            pub const fn bit(self) -> #bits {
                self as #bits
            }

            #[inline]
            pub const fn name(self) -> &'static str {
                match self {
                    #(Self::#variant_idents => #names),*
                }
            }

            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    #(#parse_arms)*
                    _ => None,
                }
            }
        }

        #(#attrs)*
        #[repr(transparent)]
        #vis struct #flags_name(#bits);

        impl #flags_name {
            #[inline(always)]
            pub const fn empty() -> Self { Self(0) }

            #[inline(always)]
            pub const fn all() -> Self { Self(#name::ALL) }

            #[inline(always)]
            pub const fn from_bits(bits: #bits) -> Self { Self(bits) }

            #[inline(always)]
            pub const fn bits(self) -> #bits { self.0 }

            #[inline(always)]
            pub const fn contains(self, flag: #name) -> bool {
                self.0 & flag.bit() != 0
            }

            #[inline]
            pub fn insert(&mut self, flag: #name) {
                self.0 |= flag.bit();
            }

            #[inline]
            pub fn remove(&mut self, flag: #name) {
                self.0 &= !flag.bit();
            }

            #[inline(always)]
            pub const fn intersects(self, other: Self) -> bool {
                self.0 & other.0 != 0
            }

            #[inline(always)]
            pub const fn is_empty(self) -> bool { self.0 == 0 }

            pub fn iter(self) -> impl Iterator<Item = #name> {
                #name::ALL_VARIANTS.iter().copied().filter(move |f| self.contains(*f))
            }
        }

        impl Default for #flags_name {
            fn default() -> Self {
                Self(0)
            }
        }

        impl From<#name> for #flags_name {
            fn from(flag: #name) -> Self {
                Self(flag.bit())
            }
        }
    }
}
