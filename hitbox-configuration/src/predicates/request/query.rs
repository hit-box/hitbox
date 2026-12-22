use std::fmt::Display;

use hitbox_http::predicates::request::QueryPredicate;
use hitbox_http::predicates::request::query::Operation as QueryOp;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::predicates::and_absent;
use crate::{RequestPredicate, error::ConfigError};

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct QueryOperation {
    #[serde(flatten)]
    params: IndexMap<String, ParamOperation>,
}

// Untagged enum to accept any scalar type and convert to String
// HTTP query parameters are always strings, but YAML allows different scalar types
#[derive(Debug, Eq, PartialEq, Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum QueryParamValue {
    String(String),
    Integer(i64),
    Boolean(bool),
}

impl Display for QueryParamValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryParamValue::String(s) => f.write_str(s),
            QueryParamValue::Integer(i) => write!(f, "{}", i),
            QueryParamValue::Boolean(b) => write!(f, "{}", b),
        }
    }
}

// Untagged enum for query parameter operations
#[derive(Debug, Eq, PartialEq, Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum ParamOperation {
    // Try explicit forms first (must be mappings)
    ExplicitEq {
        eq: QueryParamValue,
    },
    ExplicitIn {
        r#in: Vec<QueryParamValue>,
    },
    // `true` or empty: the parameter is present; `false`: it is absent
    ExplicitExists {
        #[serde(deserialize_with = "crate::predicates::deserialize_exist")]
        exists: bool,
    },

    // Fallback to implicit shortcuts
    ImplicitIn(Vec<QueryParamValue>), // Array → In
    ImplicitEq(QueryParamValue),      // Scalar → Eq (string, number, bool, etc.)
                                      // Note: No ImplicitExists - must use explicit {exists:}
}

impl ParamOperation {
    // Convert to the internal operation representation
    fn to_operation(&self) -> Operation {
        match self {
            ParamOperation::ExplicitEq { eq } => Operation::Eq(eq.to_string()),
            ParamOperation::ImplicitEq(eq) => Operation::Eq(eq.to_string()),
            ParamOperation::ExplicitIn { r#in } => {
                Operation::In(r#in.iter().map(|v| v.to_string()).collect())
            }
            ParamOperation::ImplicitIn(r#in) => {
                Operation::In(r#in.iter().map(|v| v.to_string()).collect())
            }
            ParamOperation::ExplicitExists { exists } => Operation::Exists(*exists),
        }
    }
}

// Internal canonical representation
#[derive(Debug, Eq, PartialEq, Clone)]
enum Operation {
    Eq(String),
    In(Vec<String>),
    Exists(bool),
}

impl QueryOperation {
    pub fn into_predicates<ReqBody>(
        self,
        inner: RequestPredicate<ReqBody>,
    ) -> Result<RequestPredicate<ReqBody>, ConfigError>
    where
        ReqBody: hyper::body::Body + Send + 'static,
        ReqBody::Error: std::fmt::Debug + Send,
        ReqBody::Data: Send,
    {
        Ok(self
            .params
            .into_iter()
            .fold(inner, |inner, (key, param_op)| {
                let op = param_op.to_operation();
                match op {
                    Operation::Eq(value) => Box::new(inner.query(QueryOp::eq(key, value))),
                    Operation::In(values) => Box::new(inner.query(QueryOp::any(key, values))),
                    Operation::Exists(true) => Box::new(inner.query(QueryOp::exist(key))),
                    Operation::Exists(false) => {
                        and_absent(inner, |present| present.query(QueryOp::exist(key)))
                    }
                }
            }))
    }
}
