use napi::bindgen_prelude::{Array, AsyncBlock, AsyncBlockBuilder, Buffer, BufferSlice};
use napi::{Env, Error, Result, Status};
use napi_derive::napi;
use omgui_harness_api::workspace::PromptMode;

use crate::session_actions::{DeliveryOutcome, SendResult, queued_row_id, send_prompt, sent_files, sent_images, validate_session_id};

const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;

#[napi(object, object_from_js = false)]
struct SendOutcome {
    pub state: String,
    pub message: Option<String>,
    pub row_id: Option<String>,
    pub delivery: Option<AsyncBlock<DeliveryOutcome>>,
}

#[napi(object)]
struct PromptFileInput {
    pub name: String,
    pub bytes: Buffer,
}

#[napi(object, object_to_js = false)]
struct SendInput<'env> {
    pub data_dir: String,
    pub id: String,
    pub text: String,
    pub images: Option<Array<'env>>,
    pub mode: Option<String>,
    pub files: Option<Array<'env>>,
    pub turn: Option<String>,
}

#[napi]
fn send(env: Env, request: SendInput<'_>) -> Result<AsyncBlock<SendOutcome>> {
    let SendInput { data_dir, id, text, images, mode, files, turn } = request;
    let input = validate_session_id(&id).and_then(|()| {
        let mode = match mode.as_deref() {
            None => None,
            Some("steer") => {
                let turn = turn.as_deref().map(str::parse::<u64>).transpose()
                    .map_err(|_| Error::new(Status::InvalidArg, "The steering turn must be a journal node ID"))?;
                Some(PromptMode::Steer { turn: turn.map(omgui_core_api::NodeId) })
            }
            Some("queue") => Some(PromptMode::Queue),
            Some(_) => return Err(Error::new(Status::InvalidArg, "Message delivery must be 'steer' or 'queue'")),
        };
        let images = prompt_images(images)?;
        let files = prompt_files(files)?;
        if images.is_empty() && files.is_empty() && text.trim().is_empty() {
            return Err(Error::new(Status::InvalidArg, "Enter a message to send"));
        }
        Ok((images, files, mode))
    });
    AsyncBlockBuilder::build_with_map(&env, async move {
        let (images, files, mode) = input?;
        send_prompt(data_dir, id, text, images, files, mode).await
    }, |env, result| {
        Ok(match result {
            SendResult::Settled(DeliveryOutcome { state, message }) => SendOutcome { state, message, row_id: None, delivery: None },
            SendResult::Queued { sequence, task } => {
                let delivery = AsyncBlockBuilder::new(async move {
                    Ok(task.await.unwrap_or_else(|_| DeliveryOutcome::unconfirmed("The delivery receipt was lost.".into())))
                }).build(&env)?;
                SendOutcome { state: "queued".into(), message: None, row_id: Some(queued_row_id(sequence)), delivery: Some(delivery) }
            }
        })
    })
}

fn prompt_images(images: Option<Array<'_>>) -> Result<Vec<Vec<u8>>> {
    let mut owned = Vec::new();
    if let Some(images) = images {
        if images.len() > sent_images::MAX_IMAGES {
            return Err(Error::new(Status::InvalidArg, "Send at most 8 images at a time"));
        }
        let mut remaining = sent_images::MAX_BYTES;
        owned.reserve_exact(images.len() as usize);
        for index in 0..images.len() {
            let bytes = images.get::<BufferSlice<'_>>(index)?
                .ok_or_else(|| Error::new(Status::InvalidArg, "Images must be buffers"))?;
            remaining = remaining.checked_sub(bytes.len())
                .ok_or_else(|| Error::new(Status::InvalidArg, "Images must total at most 16 MiB"))?;
            if !bytes.starts_with(sent_images::PNG_SIGNATURE) {
                return Err(Error::new(Status::InvalidArg, "Images must be PNG"));
            }
            owned.push(bytes.to_vec());
        }
    }
    Ok(owned)
}

fn prompt_files(files: Option<Array<'_>>) -> Result<Vec<sent_files::RawPromptFile>> {
    let mut owned = Vec::new();
    if let Some(files) = files {
        if files.len() > sent_files::MAX_FILES {
            return Err(Error::new(Status::InvalidArg, "Send at most 16 files at a time"));
        }
        let mut remaining = MAX_FILE_BYTES;
        owned.reserve_exact(files.len() as usize);
        for index in 0..files.len() {
            let item = files.get::<PromptFileInput>(index)?
                .ok_or_else(|| Error::new(Status::InvalidArg, "Attached files must be { name, bytes } objects"))?;
            sent_files::validate_file_name(&item.name)
                .map_err(|reason| Error::new(Status::InvalidArg, reason))?;
            if item.bytes.starts_with(sent_images::PNG_SIGNATURE) {
                return Err(Error::new(Status::InvalidArg, "Send PNG attachments as images"));
            }
            remaining = remaining.checked_sub(item.bytes.len())
                .ok_or_else(|| Error::new(Status::InvalidArg, "Attached files must total at most 32 MiB"))?;
            owned.push(sent_files::RawPromptFile {
                name: item.name,
                bytes: item.bytes.to_vec(),
            });
        }
    }
    Ok(owned)
}
