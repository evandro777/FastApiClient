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
                description: markdown(&server.description),
            })
            .collect(),
    )
}
