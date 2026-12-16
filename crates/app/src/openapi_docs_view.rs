//! Adapts structured OpenAPI operation documentation to the read-only Slint view.

use fastapiclient_core::openapi;
use slint::{ModelRc, VecModel};

use crate::{DocExample, DocMedia, DocParameter, DocRequirement, DocResponse, DocSecurity, DocServer};

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn markdown(source: &str) -> ModelRc<crate::ViewBlock> {
    model(crate::mdview::blocks(source))
}

fn code(source: Option<&str>, lang: &str) -> ModelRc<crate::ViewBlock> {
    source.map_or_else(
        || model(vec![]),
        |source| model(crate::mdview::code_block(source, lang)),
    )
}

fn code_width(source: Option<&str>) -> i32 {
    let characters = source
        .unwrap_or_default()
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    characters.saturating_mul(8).saturating_add(56).clamp(88, 100_000) as i32
}

fn examples(items: &[openapi::ExampleDoc]) -> ModelRc<DocExample> {
    model(
        items
            .iter()
            .map(|example| DocExample {
                name: example.name.clone().into(),
                description: markdown(&example.description),
                value: code(example.value.as_deref(), "json"),
                value_text: example.value.clone().unwrap_or_default().into(),
                value_inline: example.value.as_deref().is_some_and(|value| !value.contains('\n')),
                value_width: code_width(example.value.as_deref()),
                external_url: example.external_url.clone().unwrap_or_default().into(),
                reference: example.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

pub(crate) fn media(items: &[openapi::MediaDoc]) -> ModelRc<DocMedia> {
    model(
        items
            .iter()
            .map(|media| DocMedia {
                media_type: media.media_type.clone().into(),
                examples: examples(&media.examples),
                has_examples: !media.examples.is_empty(),
                schema: code(media.schema.as_deref(), "json"),
                reference: media.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

pub(crate) fn parameters(items: &[openapi::ParameterDoc]) -> ModelRc<DocParameter> {
    model(
        items
            .iter()
            .map(|parameter| DocParameter {
                name: parameter.name.clone().into(),
                location: parameter.location.clone().into(),
                type_label: parameter.type_label.clone().into(),
                required: parameter.required,
                deprecated: parameter.deprecated,
                description: markdown(&parameter.description),
                examples: examples(&parameter.examples),
                default_value: code(parameter.default.as_deref(), "json"),
                default_value_text: parameter.default.clone().unwrap_or_default().into(),
                default_value_inline: parameter.default.as_deref().is_some_and(|value| !value.contains('\n')),
                default_value_width: code_width(parameter.default.as_deref()),
                schema: code(parameter.schema.as_deref(), "json"),
                reference: parameter.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

pub(crate) fn responses(items: &[openapi::ResponseDoc]) -> ModelRc<DocResponse> {
    model(
        items
            .iter()
            .map(|response| DocResponse {
                status: response.status.clone().into(),
                description: markdown(&response.description),
                media: media(&response.media),
                has_examples: response.media.iter().any(|media| !media.examples.is_empty()),
                reference: response.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

/// The one media type every response uses, or "" when they differ or a response offers several: the view then
/// names it once instead of on every row.
pub(crate) fn shared_media(items: &[openapi::ResponseDoc]) -> String {
    let mut types = items
        .iter()
        .flat_map(|response| &response.media)
        .map(|media| media.media_type.as_str());
    let Some(first) = types.next() else {
        return String::new();
    };
    let one_each = items.iter().all(|response| response.media.len() <= 1);
    if one_each && types.all(|other| other == first) {
        first.to_string()
    } else {
        String::new()
    }
}

pub(crate) fn security(items: &[Vec<openapi::SecuritySchemeDoc>]) -> ModelRc<DocRequirement> {
    model(
        items
            .iter()
            .map(|requirement| DocRequirement {
                schemes: model(
                    requirement
                        .iter()
                        .map(|scheme| DocSecurity {
                            name: scheme.name.clone().into(),
                            details: scheme.description.clone().into(),
                        })
                        .collect(),
                ),
            })
            .collect(),
    )
}

pub(crate) fn servers(items: &[openapi::ServerDoc]) -> ModelRc<DocServer> {
    model(
        items
            .iter()
            .map(|server| DocServer {
                url: server.url.clone().into(),
                usable: openapi::remote_url(&server.url).is_some(),
                description: markdown(&server.description),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(types: &[&str]) -> openapi::ResponseDoc {
        openapi::ResponseDoc {
            status: "200".into(),
            description: String::new(),
            media: types
                .iter()
                .map(|media_type| openapi::MediaDoc {
                    media_type: (*media_type).into(),
                    examples: vec![],
                    schema: None,
                    reference: None,
                })
                .collect(),
            reference: None,
        }
    }

    #[test]
    fn a_media_type_is_shared_only_when_every_response_uses_the_same_one() {
        assert_eq!(
            shared_media(&[
                response(&["application/json"]),
                response(&[]),
                response(&["application/json"])
            ]),
            "application/json"
        );
        assert_eq!(
            shared_media(&[response(&["application/json"]), response(&["text/plain"])]),
            ""
        );
        assert_eq!(shared_media(&[response(&["application/json", "text/plain"])]), "");
        assert_eq!(shared_media(&[response(&[])]), "");
    }
}
