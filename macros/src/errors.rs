use proc_macro2::Span;
use quote::{format_ident, quote};
use syn::{Attribute, Data, DeriveInput, Error, Fields, LitStr, spanned::Spanned};

macro_rules! err {
    ($msg: expr, $span: expr) => {
        Error::new($span, $msg)
    };
}

#[derive(Debug, Clone)]
enum Interpolation {
    Positioned,
    Indexed(usize),
    Named(String),
}

fn parse_template(str: &str) -> Result<Vec<Interpolation>, String> {
    let mut res = vec![];
    let mut chars = str.chars().peekable();
    let mut in_part = false;

    while let Some(char) = chars.peek() {
        if *char == '{' {
            chars.next();
            if in_part {
                in_part = false;
            } else {
                in_part = true;
            }
        } else if in_part {
            if *char == '}' {
                chars.next();
                res.push(Interpolation::Positioned);
                in_part = false;
            } else if char.is_digit(10) {
                let mut buffer = String::new();

                while let Some(ch) = chars.peek() {
                    if *ch == '}' {
                        break;
                    } else if ch.is_digit(10) {
                        buffer.push(*ch);
                        chars.next();
                    } else {
                        return Err(format!("Invalid number: {ch}"));
                    }
                }

                chars.next_if_eq(&'}').ok_or("Expected \"}\" at end")?;
                res.push(Interpolation::Indexed(
                    buffer.parse::<usize>().map_err(|e| e.to_string())?,
                ));
                in_part = false;
            } else if char.is_ascii_alphabetic() {
                let mut buffer = String::new();

                while let Some(ch) = chars.peek() {
                    if *ch == '}' {
                        break;
                    } else if ch.is_ascii_alphanumeric() {
                        buffer.push(*ch);
                        chars.next();
                    } else {
                        return Err(format!("Invalid identifier: {ch}"));
                    }
                }

                chars.next_if_eq(&'}').ok_or("Expected \"}\" at end")?;
                res.push(Interpolation::Named(buffer));
                in_part = false;
            } else {
                return Err(format!("Invalid interpolation character: {char}"));
            }
        } else {
            chars.next();
        }
    }

    if in_part {
        return Err("Got single \"{\"".to_owned());
    }

    Ok(res)
}

pub fn generate_errors(input: DeriveInput) -> proc_macro2::TokenStream {
    let name = &input.ident;

    let variants = if let Data::Enum(data_enum) = &input.data {
        &data_enum.variants
    } else {
        return err!("Expected enum", name.span()).into_compile_error();
    };

    let arms = variants.iter().map(|variant| {
        let variant_name = &variant.ident;
        let fields = &variant.fields;

        let msg = (match get_error_msg(&variant.attrs) {
            Ok(v) => v,
            Err(e) => return e.into_compile_error(),
        })
        .unwrap_or_else(|| format!("{}", variant_name));
        let template = match parse_template(&msg) {
            Err(e) => return err!(e, Span::call_site()).into_compile_error(),
            Ok(t) => t,
        };

        match fields {
            Fields::Named(fields) => {
                let field_names = fields
                    .named
                    .iter()
                    .filter_map(|f| f.ident.as_ref())
                    .collect::<Vec<_>>();

                let mut inserted: Vec<usize> = Vec::with_capacity(template.len());

                let mut idx = 0usize;
                for t in &template {
                    match t {
                        Interpolation::Indexed(_) => {
                            return err!("Unsupported interpolation here", variant.span())
                                .into_compile_error();
                        }
                        Interpolation::Named(name) => {
                            // Named placeholders are captured from the bindings
                            // the pattern introduces; only `{}` needs an
                            // explicit argument.
                            if field_names.iter().find(|i| **i == name).is_none() {
                                return err!(format!("No such key: {name}"), variant.span())
                                    .into_compile_error();
                            }
                        }
                        Interpolation::Positioned => {
                            if idx >= fields.named.len() {
                                return err!(
                                    format!(
                                        "No {idx}{} field",
                                        match idx {
                                            1 => "st",
                                            2 => "nd",
                                            3 => "rd",
                                            _ => "th",
                                        }
                                    ),
                                    variant.span()
                                )
                                .into_compile_error();
                            }

                            if !inserted.contains(&idx) {
                                inserted.push(idx);
                            }

                            idx += 1;
                        }
                    }
                }

                let inserted = inserted
                    .into_iter()
                    .map(|i| field_names[i])
                    .collect::<Vec<_>>();

                quote! {
                    #name::#variant_name { #(#field_names),* } => {
                        write!(f, #msg, #(#inserted),*)
                    }
                }
            }
            Fields::Unnamed(fields) => {
                let field_names = fields
                    .unnamed
                    .iter()
                    .enumerate()
                    .map(|(i, _)| format_ident!("_{i}"));
                let mut inserted: Vec<usize> = Vec::with_capacity(template.len());

                let mut idx = 0usize;
                for t in &template {
                    match t {
                        Interpolation::Indexed(idx) => {
                            if *idx >= fields.unnamed.len() {
                                return err!(
                                    format!(
                                        "No {idx}{} field",
                                        match idx {
                                            1 => "st",
                                            2 => "nd",
                                            3 => "rd",
                                            _ => "th",
                                        }
                                    ),
                                    variant.span()
                                )
                                .into_compile_error();
                            }

                            if !inserted.contains(idx) {
                                inserted.push(*idx);
                            }
                        }
                        Interpolation::Named(_) => {
                            return err!("Unsupported interpolation here", variant.span())
                                .into_compile_error();
                        }
                        Interpolation::Positioned => {
                            if idx >= fields.unnamed.len() {
                                return err!(
                                    format!(
                                        "No {idx}{} field",
                                        match idx {
                                            1 => "st",
                                            2 => "nd",
                                            3 => "rd",
                                            _ => "th",
                                        }
                                    ),
                                    variant.span()
                                )
                                .into_compile_error();
                            }

                            if !inserted.contains(&idx) {
                                inserted.push(idx);
                            }

                            idx += 1;
                        }
                    }
                }

                let inserted = inserted
                    .into_iter()
                    .map(|i| format_ident!("_{i}"))
                    .collect::<Vec<_>>();

                quote! {
                    #name::#variant_name( #(#field_names),* ) => {
                        write!(f, #msg, #(#inserted),*)
                    }
                }
            }
            Fields::Unit => {
                quote! {
                    #name::#variant_name => {
                        write!(f, #msg)
                    }
                }
            }
        }
    });

    let (impl_, ty_, where_) = &input.generics.split_for_impl();

    quote! {
        impl #impl_ std::fmt::Display for #name #ty_ #where_ {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    #(#arms),*
                }
            }
        }

        impl #impl_ std::error::Error for #name #ty_ #where_ {}
    }
}

fn get_error_msg(attrs: &[Attribute]) -> Result<Option<String>, Error> {
    for attr in attrs {
        if attr.path().is_ident("error") {
            let lit: LitStr = attr.parse_args()?;
            return Ok(Some(lit.value()));
        }
    }
    Ok(None)
}
