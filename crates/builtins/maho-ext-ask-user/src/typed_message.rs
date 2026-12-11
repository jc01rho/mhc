use maho_ai::types::ImageContent;
use maho_ext_api::QuestionResponse;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
/// A regular message the user submits while a blocking question waits is that question's answer (senpi#3774).
pub const TYPED_MESSAGE: &str = "typed_message";
pub const IMAGE_ONLY_ANSWER: &str = "(The user answered with the attached image.)";
/// The UI abort reason a typed message carries: the UI did not answer, so it must report the extension's response.
#[derive(Clone, Debug)]
pub struct QuestionAnsweredByMessage {
    pub response: QuestionResponse,
}
pub fn question_answered_by_message(response: QuestionResponse) -> QuestionAnsweredByMessage {
    QuestionAnsweredByMessage { response }
}
fn typed_message_images() -> &'static Mutex<HashMap<usize, Vec<ImageContent>>> {
    static IMAGES: OnceLock<Mutex<HashMap<usize, Vec<ImageContent>>>> = OnceLock::new();
    IMAGES.get_or_init(|| Mutex::new(HashMap::new()))
}
fn response_key(response: &QuestionResponse) -> usize {
    response as *const QuestionResponse as usize
}
pub fn store_typed_message_images(response: &QuestionResponse, images: Vec<ImageContent>) {
    typed_message_images()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(response_key(response), images);
}
pub fn take_typed_message_images(response: &QuestionResponse) -> Vec<ImageContent> {
    typed_message_images()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&response_key(response))
        .unwrap_or_default()
}
