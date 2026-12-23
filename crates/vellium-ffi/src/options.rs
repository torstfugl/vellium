// SPDX-License-Identifier: MIT
//! Checks decoded arguments and turns them into what vellium-host takes.

use std::path::{Path, PathBuf};

use url::Url;
use vellium_host::{
    PageResponse, UrlDocument,
    embedded::{
        EmbedOptions, FileDialog, MessageBox, MessageButtons, MessageIcon, MessageResult,
        ResizeDirection, WindowIcon, WindowMode,
    },
};

use crate::{error::Error, types};

/// [`types::Options`] with its text copied.
#[derive(Debug)]
pub(crate) struct OptionText {
    pub url: String,
    pub html: Option<String>,
    pub cookies: Option<String>,
    pub app_name: Option<String>,
    pub title: Option<String>,
    pub icon: Option<String>,
    pub data_directory: Option<String>,
    pub asset_root: Option<String>,
    pub test_control: Option<String>,
}

pub(crate) fn window(raw: &types::Options, text: OptionText) -> Result<EmbedOptions, Error> {
    let url = Url::parse(&text.url)
        .map_err(|error| Error::argument(format_args!("{:?}: {error}", text.url)))?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
        return Err(Error::argument("the page needs a plain http or https URL"));
    }
    if raw.width == 0 || raw.height == 0 {
        return Err(Error::argument("the window needs a size"));
    }
    let inspector = match raw.dev_tools_port {
        -1 => None,
        port => {
            let port = u16::try_from(port)
                .map_err(|_| Error::argument("the dev tools port is out of range"))?;
            Some(([127, 0, 0, 1], port).into())
        }
    };
    let app_name = text.app_name.unwrap_or_else(|| "Vellium".into());
    Ok(EmbedOptions {
        document: UrlDocument {
            url,
            response: text.html.map(|html| PageResponse {
                html,
                cookies: text
                    .cookies
                    .iter()
                    .flat_map(|cookies| cookies.lines())
                    .map(str::to_owned)
                    .collect(),
            }),
            title: text.title.unwrap_or_else(|| app_name.clone()),
            app_name,
            width: raw.width,
            height: raw.height,
            resizable: raw.resizable != 0,
            asset_root: text.asset_root.map(PathBuf::from),
        },
        min_size: min_size(raw.min_width.into(), raw.min_height.into()),
        center: raw.center != 0,
        decorations: raw.chromeless == 0,
        activate: raw.activate != 0,
        mode: mode(raw.mode)?,
        icon: text.icon.as_deref().map(icon).transpose()?,
        background: u32::try_from(raw.background).ok().map(|color| {
            let [_, r, g, b] = color.to_be_bytes();
            [r, g, b]
        }),
        data_directory: text.data_directory.map(PathBuf::from),
        inspector,
        test_control: text.test_control.map(PathBuf::from),
    })
}

pub(crate) fn icon(path: &str) -> Result<WindowIcon, Error> {
    WindowIcon::load(Path::new(path)).map_err(Error::argument)
}

pub(crate) fn min_size(width: f64, height: f64) -> Option<(f64, f64)> {
    (width > 0.0 || height > 0.0).then_some((width, height))
}

pub(crate) fn mode(value: u32) -> Result<WindowMode, Error> {
    Ok(match value {
        0 => WindowMode::Normal,
        1 => WindowMode::Minimized,
        2 => WindowMode::Maximized,
        3 => WindowMode::FullScreen,
        _ => return Err(Error::argument("unknown window mode")),
    })
}

pub(crate) fn mode_value(mode: WindowMode) -> u32 {
    match mode {
        WindowMode::Normal => 0,
        WindowMode::Minimized => 1,
        WindowMode::Maximized => 2,
        WindowMode::FullScreen => 3,
    }
}

/// Clockwise from the top edge.
pub(crate) fn edge(value: u32) -> Result<ResizeDirection, Error> {
    use ResizeDirection::*;
    [
        North, NorthEast, East, SouthEast, South, SouthWest, West, NorthWest,
    ]
    .get(value as usize)
    .copied()
    .ok_or_else(|| Error::argument("unknown window edge"))
}

/// [`types::FileDialog`] with its text copied.
#[derive(Debug, Default)]
pub(crate) struct DialogText {
    pub title: Option<String>,
    pub directory: Option<String>,
    pub file_name: Option<String>,
    pub filters: Option<String>,
}

pub(crate) fn file_dialog(
    kind: u32,
    multiple: bool,
    text: DialogText,
) -> Result<FileDialog, Error> {
    let DialogText {
        title,
        file_name,
        directory,
        filters,
    } = text;
    let directory = directory.map(PathBuf::from);
    let filters = filters
        .iter()
        .flat_map(|text| text.lines())
        .map(|line| {
            let mut parts = line.split('|').map(str::to_owned);
            let name = parts.next().unwrap_or_default();
            let extensions: Vec<_> = parts.collect();
            if extensions.iter().any(|extension| extension.is_empty()) || extensions.is_empty() {
                return Err(Error::argument(format_args!("bad file filter {line:?}")));
            }
            Ok((name, extensions))
        })
        .collect::<Result<_, _>>()?;
    Ok(match kind {
        0 => FileDialog::PickFiles {
            title,
            directory,
            filters,
            multiple,
        },
        1 => FileDialog::SaveFile {
            title,
            directory,
            file_name,
            filters,
        },
        2 => FileDialog::PickFolder { title, directory },
        _ => return Err(Error::argument("unknown file dialog kind")),
    })
}

pub(crate) fn message_box(
    raw: &types::MessageBox,
    title: Option<String>,
    text: Option<String>,
) -> Result<MessageBox, Error> {
    Ok(MessageBox {
        title: title.unwrap_or_default(),
        text: text.unwrap_or_default(),
        icon: match raw.icon {
            0 => MessageIcon::Info,
            1 => MessageIcon::Warning,
            2 => MessageIcon::Error,
            _ => return Err(Error::argument("unknown message icon")),
        },
        buttons: match raw.buttons {
            0 => MessageButtons::Ok,
            1 => MessageButtons::OkCancel,
            2 => MessageButtons::YesNo,
            3 => MessageButtons::YesNoCancel,
            _ => return Err(Error::argument("unknown message buttons")),
        },
    })
}

pub(crate) fn message_result(result: MessageResult) -> i32 {
    match result {
        MessageResult::Ok => 0,
        MessageResult::Cancel => 1,
        MessageResult::Yes => 2,
        MessageResult::No => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_filters_need_a_name_and_extensions() {
        let parse = |filters: &str| {
            file_dialog(
                0,
                true,
                DialogText {
                    filters: Some(filters.into()),
                    ..DialogText::default()
                },
            )
        };
        let FileDialog::PickFiles { filters, .. } = parse("Images|png|jpg\nText|txt").unwrap()
        else {
            panic!("expected an open dialog");
        };
        assert_eq!(
            filters,
            [
                (
                    "Images".to_owned(),
                    vec!["png".to_owned(), "jpg".to_owned()]
                ),
                ("Text".to_owned(), vec!["txt".to_owned()]),
            ]
        );
        assert!(parse("Images").is_err());
        assert!(parse("Images|").is_err());
        assert!(file_dialog(9, false, DialogText::default()).is_err());
    }

    #[test]
    fn edges_run_clockwise_and_unknown_values_fail() {
        assert_eq!(edge(0).unwrap(), ResizeDirection::North);
        assert_eq!(edge(2).unwrap(), ResizeDirection::East);
        assert_eq!(edge(7).unwrap(), ResizeDirection::NorthWest);
        assert!(edge(8).is_err());
        for value in 0..4 {
            assert_eq!(mode_value(mode(value).unwrap()), value);
        }
        assert!(mode(4).is_err());
    }
}
