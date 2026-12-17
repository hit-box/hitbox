//! CacheableRequest trait implementation generator.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};

use super::parser::Source;

/// Generator for CacheableRequest trait implementation.
#[derive(Debug)]
pub struct CacheableRequestImpl<'a> {
    source: &'a Source,
}

impl<'a> CacheableRequestImpl<'a> {
    pub fn new(source: &'a Source) -> Self {
        Self { source }
    }
}

impl<'a> ToTokens for CacheableRequestImpl<'a> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.source.ident;
        let (impl_generics, ty_generics, where_clause) = self.source.generics.split_for_impl();

        let expanded = quote! {
            impl #impl_generics hitbox::CacheableRequest for #name #ty_generics #where_clause {
                type CachePolicyFuture<'__a, __P, __E, __TE> = ::std::pin::Pin<
                    ::std::boxed::Box<
                        dyn ::std::future::Future<
                            Output = (
                                hitbox::RequestCachePolicy<Self>,
                                ::std::vec::Vec<hitbox::tag::CacheTag>,
                            )
                        > + Send + '__a
                    >
                >
                where
                    Self: '__a,
                    __P: hitbox::predicate::Predicate<Subject = Self> + Send + Sync + '__a,
                    __E: hitbox::Extractor<Subject = Self> + Send + Sync + '__a,
                    __TE: hitbox::tag::TagExtractor<Subject = Self> + Send + Sync + '__a;

                fn cache_policy<'__a, __P, __E, __TE>(
                    self,
                    predicates: __P,
                    extractors: __E,
                    tag_extractor: ::std::option::Option<__TE>,
                ) -> Self::CachePolicyFuture<'__a, __P, __E, __TE>
                where
                    Self: '__a,
                    __P: hitbox::predicate::Predicate<Subject = Self> + Send + Sync + '__a,
                    __E: hitbox::Extractor<Subject = Self> + Send + Sync + '__a,
                    __TE: hitbox::tag::TagExtractor<Subject = Self> + Send + Sync + '__a,
                {
                    ::std::boxed::Box::pin(async move {
                        match predicates.check(self).await {
                            ::std::result::Result::Ok(
                                hitbox::predicate::PredicateResult::Cacheable(subject),
                            ) => {
                                let (subject, key) = match extractors.get(subject).await {
                                    ::std::result::Result::Ok(parts) => parts.into_cache_key(),
                                    ::std::result::Result::Err(rejected) => {
                                        return (
                                            hitbox::CachePolicy::NonCacheable(
                                                hitbox::NonCacheableRequest::key_rejected(rejected)
                                            ),
                                            ::std::vec::Vec::new(),
                                        );
                                    }
                                };
                                let (subject, tags) = match tag_extractor {
                                    ::std::option::Option::Some(__te) => {
                                        match __te.extract_tags(subject).await {
                                            ::std::result::Result::Ok(tagged) => tagged,
                                            ::std::result::Result::Err(rejected) => {
                                                return (
                                                    hitbox::CachePolicy::NonCacheable(
                                                        hitbox::NonCacheableRequest::tag_rejected(
                                                            rejected
                                                        )
                                                    ),
                                                    ::std::vec::Vec::new(),
                                                );
                                            }
                                        }
                                    }
                                    ::std::option::Option::None => {
                                        (subject, ::std::vec::Vec::new())
                                    }
                                };
                                (
                                    hitbox::CachePolicy::Cacheable(
                                        hitbox::CacheablePolicyData::new(key, subject)
                                    ),
                                    tags,
                                )
                            }
                            ::std::result::Result::Ok(
                                hitbox::predicate::PredicateResult::NonCacheable(subject),
                            ) => {
                                (
                                    hitbox::CachePolicy::NonCacheable(
                                        hitbox::NonCacheableRequest::by_predicate(subject)
                                    ),
                                    ::std::vec::Vec::new(),
                                )
                            }
                            ::std::result::Result::Err(failed) => {
                                (
                                    hitbox::CachePolicy::NonCacheable(
                                        hitbox::NonCacheableRequest::predicate_failed(failed)
                                    ),
                                    ::std::vec::Vec::new(),
                                )
                            }
                        }
                    })
                }
            }
        };

        tokens.extend(expanded);
    }
}
