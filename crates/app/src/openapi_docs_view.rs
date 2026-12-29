//! Adapts structured OpenAPI operation documentation to the read-only Slint view.

use fastapiclient_core::openapi;
use serde_json::Value;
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
                key: example.key.as_deref().unwrap_or("").into(),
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

fn media(owner: &str, items: &[openapi::MediaDoc]) -> ModelRc<DocMedia> {
    model(
        items
            .iter()
            .map(|media| DocMedia {
                pointer: format!(
                    "{owner}/content/{}",
                    fastapiclient_core::contract::escape(&media.media_type)
                )
                .into(),
                media_type: media.media_type.clone().into(),
                examples: examples(&media.examples),
                has_examples: !media.examples.is_empty(),
                schema: code(media.schema.as_deref(), "json"),
                reference: media.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

pub(crate) fn mark(mark: openapi::Mark) -> i32 {
    match mark {
        openapi::Mark::None => 0,
        openapi::Mark::Changed => 1,
        openapi::Mark::New => 2,
        openapi::Mark::Removed => 3,
    }
}

pub(crate) fn parameters(items: &[openapi::ParameterDoc], marks: &[openapi::Mark]) -> ModelRc<DocParameter> {
    model(
        items
            .iter()
            .enumerate()
            .map(|(i, parameter)| DocParameter {
                pointer: parameter.pointer.clone().into(),
                mark: mark(marks.get(i).copied().unwrap_or_default()),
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

pub(crate) fn responses(items: &[openapi::ResponseDoc], marks: &[openapi::Mark]) -> ModelRc<DocResponse> {
    model(
        items
            .iter()
            .enumerate()
            .map(|(i, response)| DocResponse {
                pointer: response.pointer.clone().into(),
                mark: mark(marks.get(i).copied().unwrap_or_default()),
                status: response.status.clone().into(),
                description: markdown(&response.description),
                media: media(&response.pointer, &response.media),
                has_examples: response.media.iter().any(|media| !media.examples.is_empty()),
                reference: response.reference.clone().unwrap_or_default().into(),
            })
            .collect(),
    )
}

/// Fills the Docs page for one operation. `draft` is what is shown; blocks it changed against `applied` carry a mark.
/// Without a draft pass `None`. An operation the draft dropped still shows as applied, unmarked.
pub(crate) fn publish(ui: &crate::Main, applied: Option<&Value>, draft: Option<&Value>, pointer: Option<&str>) {
    // A route renamed in the draft has another pointer there: until the caller names that one, show what is applied.
    let in_draft = draft
        .zip(pointer)
        .is_some_and(|(draft, pointer)| openapi::operations(draft).iter().any(|o| o.pointer == pointer));
    let shown = if in_draft { draft } else { applied };
    let found = shown
        .zip(pointer)
        .and_then(|(document, pointer)| openapi::operations(document).into_iter().find(|o| o.pointer == pointer));
    let overlay = shown
        .zip(pointer)
        .and_then(|(document, pointer)| openapi::operation_overlay(applied, document, pointer));
    let (method, path) = found.map_or_else(Default::default, |o| (o.method.to_ascii_uppercase(), o.path.to_owned()));
    let docs = overlay.as_ref().map(|overlay| &overlay.docs);
    let marks = overlay.as_ref();
    ui.set_operation_mark(marks.map_or(0, |overlay| mark(overlay.header)));
    let summary = docs.map_or("", |docs| docs.summary.as_str());
    let description = docs.map_or("", |docs| docs.description.as_str());
    ui.set_operation_summary(summary.into());
    ui.set_operation_id(docs.map_or("", |docs| docs.operation_id.as_str()).into());
    ui.set_operation_deprecated(docs.is_some_and(|docs| docs.deprecated));
    ui.set_has_operation_description(!description.is_empty());
    // shortcut: Slint styles a subset, so a heading, table or image shows the source; translate those if asked.
    ui.set_operation_description(model(crate::mdview::blocks(description)));
    ui.set_operation_method(method.into());
    ui.set_operation_path(path.into());
    let parameters = docs.map_or(&[][..], |docs| docs.parameters.as_slice());
    ui.set_operation_parameters(self::parameters(
        parameters,
        marks.map_or(&[][..], |overlay| overlay.parameters.as_slice()),
    ));
    let body = docs.and_then(|docs| docs.request_body.as_ref());
    ui.set_operation_has_body(body.is_some());
    ui.set_operation_body_mark(marks.map_or(0, |overlay| mark(overlay.body)));
    ui.set_operation_body_required(body.is_some_and(|body| body.required));
    ui.set_operation_body_description(model(
        body.map_or_else(Vec::new, |body| crate::mdview::blocks(&body.description)),
    ));
    ui.set_operation_body_media(body.map_or_else(|| model(vec![]), |body| media(&body.pointer, &body.media)));
    ui.set_operation_body_has_examples(
        body.is_some_and(|body| body.media.iter().any(|media| !media.examples.is_empty())),
    );
    ui.set_operation_body_reference(body.and_then(|body| body.reference.as_deref()).unwrap_or("").into());
    let responses = docs.map_or(&[][..], |docs| docs.responses.as_slice());
    ui.set_operation_media_shared(shared_media(responses).into());
    ui.set_operation_responses(self::responses(
        responses,
        marks.map_or(&[][..], |overlay| overlay.responses.as_slice()),
    ));
    let security = docs.and_then(|docs| docs.security.as_ref());
    ui.set_operation_security_defined(security.is_some());
    ui.set_operation_security(self::security(security.map_or(&[][..], Vec::as_slice)));
    ui.set_operation_servers(servers(docs.map_or(&[][..], |docs| docs.servers.as_slice())));
    ui.set_operation_references(model(docs.map_or_else(Vec::new, |docs| {
        docs.references.iter().cloned().map(slint::SharedString::from).collect()
    })));
    ui.set_fold_parameters(false);
    ui.set_fold_body(false);
    ui.set_fold_responses(false);
    ui.set_fold_security(false);
    ui.set_fold_servers(false);
    ui.set_operation_body_expanded(false);
    ui.set_operation_body_schema_expanded(-1);
    ui.set_operation_parameter_expanded(-1);
    ui.set_operation_response_expanded(-1);
    ui.set_operation_schema_response_expanded(-1);
    ui.set_operation_schema_media_expanded(-1);
    ui.set_docs_error("".into());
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
            pointer: String::new(),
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
