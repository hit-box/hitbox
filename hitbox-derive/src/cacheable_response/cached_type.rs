//! Generated cached type for types with skipped fields.

use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::Ident;

use super::parser::Source;

/// Generated cached type for types with skipped fields.
///
/// All fields are included. Skipped fields get `#[serde(skip, default)]`
/// so they are not serialized. The rkyv format doesn't use serde: it stores the
/// default value of a skipped field (see [`RkyvSkip`]). A custom `Clone` impl
/// ([`CloneImpl`]) defaults skipped fields instead of cloning them.
#[derive(Debug)]
pub struct CachedType<'a> {
    source: &'a Source,
}

impl<'a> CachedType<'a> {
    pub fn new(source: &'a Source) -> Self {
        Self { source }
    }

    pub fn ident(&self) -> Ident {
        format_ident!("{}Cached", self.source.ident)
    }
}

impl<'a> ToTokens for CachedType<'a> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let cached_name = self.ident();
        let rkyv_skip = RkyvSkip::new(self);
        let rkyv_skip_name = rkyv_skip.ident();
        let (impl_generics, _, where_clause) = self.source.generics.split_for_impl();

        let fields: Vec<_> = self
            .source
            .fields()
            .map(|f| {
                let ident = f.ident.as_ref().expect("named field");
                let ty = &f.ty;
                let vis = &f.vis;
                if f.skip {
                    quote! {
                        #[serde(skip, default)]
                        #[cfg_attr(feature = "rkyv_format", rkyv(with = #rkyv_skip_name))]
                        #vis #ident: #ty
                    }
                } else {
                    quote! { #vis #ident: #ty }
                }
            })
            .collect();

        let expanded = quote! {
            #rkyv_skip

            /// Auto-generated cached representation.
            #[derive(hitbox::serde::Serialize, hitbox::serde::Deserialize)]
            #[serde(crate = "hitbox::serde")]
            #[cfg_attr(
                feature = "rkyv_format",
                derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
            )]
            pub struct #cached_name #impl_generics #where_clause {
                #(#fields,)*
            }
        };

        tokens.extend(expanded);
    }
}

/// Generated rkyv wrapper for the skipped fields of a cached type.
///
/// It stores the default value in place of the field, and gives the default
/// value for whatever is stored. The archived layout stays the one of 0.2.1, so
/// entries written by 0.2.1 can still be read. `rkyv::with::Skip` would change
/// the layout: rkyv then reads the end of an old entry as the other fields.
///
/// The wrapper is generated, not a type of `hitbox-fn`, because the
/// `rkyv_format` feature here is the one of the user's crate, and it need not
/// turn on the feature of `hitbox-fn`.
#[derive(Debug)]
pub struct RkyvSkip {
    ident: Ident,
}

impl RkyvSkip {
    pub fn new(cached_type: &CachedType) -> Self {
        Self {
            ident: format_ident!("{}RkyvSkip", cached_type.ident()),
        }
    }

    pub fn ident(&self) -> &Ident {
        &self.ident
    }
}

impl ToTokens for RkyvSkip {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.ident;
        tokens.extend(quote! {
            #[cfg(feature = "rkyv_format")]
            #[doc(hidden)]
            pub struct #name;

            #[cfg(feature = "rkyv_format")]
            const _: () = {
                use ::std::default::Default;
                use ::std::result::Result;
                use rkyv::rancor::Fallible;
                use rkyv::with::{ArchiveWith, DeserializeWith, SerializeWith};
                use rkyv::{Archive, Place, Serialize};

                impl<__F: Archive> ArchiveWith<__F> for #name {
                    type Archived = __F::Archived;
                    type Resolver = (__F, __F::Resolver);

                    fn resolve_with(
                        _: &__F,
                        (default, resolver): Self::Resolver,
                        out: Place<Self::Archived>,
                    ) {
                        default.resolve(resolver, out);
                    }
                }

                impl<__F, __S> SerializeWith<__F, __S> for #name
                where
                    __F: Serialize<__S> + Default,
                    __S: Fallible + ?Sized,
                {
                    fn serialize_with(
                        _: &__F,
                        serializer: &mut __S,
                    ) -> Result<Self::Resolver, __S::Error> {
                        let default = <__F as Default>::default();
                        let resolver = default.serialize(serializer)?;
                        Result::Ok((default, resolver))
                    }
                }

                impl<__F, __D> DeserializeWith<__F::Archived, __F, __D> for #name
                where
                    __F: Archive + Default,
                    __D: Fallible + ?Sized,
                {
                    fn deserialize_with(
                        _: &__F::Archived,
                        _: &mut __D,
                    ) -> Result<__F, __D::Error> {
                        Result::Ok(<__F as Default>::default())
                    }
                }
            };
        });
    }
}

/// Custom `Clone` impl for the generated cached type.
///
/// Non-skipped fields are cloned normally. Skipped fields are reconstructed
/// via `SkippedFieldDefault::skipped_default()`, preventing sensitive data
/// from leaking into cache storage when the FSM clones for persistence.
#[derive(Debug)]
pub struct CloneImpl<'a> {
    source: &'a Source,
    cached_type: &'a CachedType<'a>,
}

impl<'a> CloneImpl<'a> {
    pub fn new(source: &'a Source, cached_type: &'a CachedType<'a>) -> Self {
        Self {
            source,
            cached_type,
        }
    }
}

impl<'a> ToTokens for CloneImpl<'a> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let cached_name = self.cached_type.ident();
        let (impl_generics, ty_generics, where_clause) = self.source.generics.split_for_impl();

        let clone_fields: Vec<_> = self
            .source
            .fields()
            .map(|f| {
                let ident = f.ident.as_ref().expect("named field");
                if f.skip {
                    quote! { #ident: hitbox_fn::SkippedFieldDefault::skipped_default() }
                } else {
                    quote! { #ident: hitbox_fn::CachedFieldClone::cached_clone(&self.#ident) }
                }
            })
            .collect();

        let expanded = quote! {
            impl #impl_generics Clone for #cached_name #ty_generics #where_clause {
                fn clone(&self) -> Self {
                    Self {
                        #(#clone_fields,)*
                    }
                }
            }
        };

        tokens.extend(expanded);
    }
}
