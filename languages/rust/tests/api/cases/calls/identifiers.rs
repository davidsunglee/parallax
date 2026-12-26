use parallax::prelude::*;
use parallax_case_runner::api_calls::ApiCalls;

use super::super::models::identifier_tpcs_document::UuidLeaf;
use super::super::models::identifier_tph_document::StringLeaf;
use super::super::models::identifier_types::{Int32Parent, Int64Parent, StringParent, UuidParent};

pub fn int32_parents() -> ApiCalls {
    ApiCalls::typed().read(|| Int32Parent::all().include(|p| p.children().parent()))
}

pub fn int64_parents() -> ApiCalls {
    ApiCalls::typed().read(|| Int64Parent::all().include(|p| p.children().parent()))
}

pub fn string_parents() -> ApiCalls {
    ApiCalls::typed().read(|| StringParent::all().include(|p| p.children().parent()))
}

pub fn uuid_parents() -> ApiCalls {
    ApiCalls::typed().read(|| UuidParent::all().include(|p| p.children().parent()))
}

pub fn inherited_string_parents() -> ApiCalls {
    ApiCalls::typed().read(|| StringLeaf::all().include(|p| p.children().parent()))
}

pub fn inherited_uuid_parents() -> ApiCalls {
    ApiCalls::typed().read(|| UuidLeaf::all().include(|p| p.children().parent()))
}
