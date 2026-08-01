use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfigSelection {
    Default,
    Absolute(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupAction {
    Run(ConfigSelection),
    Version,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
enum StartupError {
    #[error("process argument vector is missing the executable name")]
    MissingProgramName,
    #[error("--config requires an absolute path")]
    MissingConfigPath,
    #[error("--config path must not be empty")]
    EmptyConfigPath,
    #[error("--config path must be absolute")]
    RelativeConfigPath,
    #[error("--config may be specified only once")]
    DuplicateConfigOption,
    #[error("unknown command-line option")]
    UnknownOption,
    #[error("unexpected command-line argument")]
    UnexpectedArgument,
}

fn select_startup(
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<StartupAction, StartupError> {
    let mut arguments = arguments.into_iter();
    let program = arguments.next().ok_or(StartupError::MissingProgramName)?;
    let Some(option) = arguments.next() else {
        return Ok(StartupAction::Run(ConfigSelection::Default));
    };
    if option == OsStr::new("-v") || option == OsStr::new("--version") {
        if let Some(extra) = arguments.next() {
            return Err(classify_argument(&extra));
        }
        return Ok(StartupAction::Version);
    }
    select_config(std::iter::once(program).chain(std::iter::once(option)).chain(arguments))
        .map(StartupAction::Run)
}

fn version_text() -> String {
    format!(
        "r2rtc {} commitId={}",
        env!("CARGO_PKG_VERSION"),
        env!("R2RTC_COMMIT_ID")
    )
}

fn select_config(
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<ConfigSelection, StartupError> {
    let mut arguments = arguments.into_iter();
    arguments.next().ok_or(StartupError::MissingProgramName)?;
    let Some(option) = arguments.next() else {
        return Ok(ConfigSelection::Default);
    };
    if option != OsStr::new("--config") {
        return Err(classify_argument(&option));
    }
    let path = arguments.next().ok_or(StartupError::MissingConfigPath)?;
    if path == OsStr::new("--config") {
        return Err(StartupError::DuplicateConfigOption);
    }
    if path.is_empty() {
        return Err(StartupError::EmptyConfigPath);
    }
    if !Path::new(&path).is_absolute() {
        return Err(StartupError::RelativeConfigPath);
    }
    if let Some(extra) = arguments.next() {
        if extra == OsStr::new("--config") {
            return Err(StartupError::DuplicateConfigOption);
        }
        return Err(classify_argument(&extra));
    }
    Ok(ConfigSelection::Absolute(PathBuf::from(path)))
}

fn classify_argument(argument: &OsStr) -> StartupError {
    if argument.to_string_lossy().starts_with('-') {
        StartupError::UnknownOption
    } else {
        StartupError::UnexpectedArgument
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{ConfigSelection, StartupAction, StartupError, select_config, select_startup, version_text};

    #[test]
    fn short_version_option_selects_version_output() {
        let arguments = [OsString::from("r2rtc"), OsString::from("-v")];

        assert_eq!(select_startup(arguments), Ok(StartupAction::Version));
    }

    #[test]
    fn long_version_option_selects_version_output() {
        let arguments = [OsString::from("r2rtc"), OsString::from("--version")];

        assert_eq!(select_startup(arguments), Ok(StartupAction::Version));
    }

    #[test]
    fn version_output_contains_package_version_and_commit_id() {
        let output = version_text();

        assert!(output.starts_with(concat!("r2rtc ", env!("CARGO_PKG_VERSION"))));
        assert!(output.contains(" commitId="));
        assert!(!output.ends_with("commitId="));
    }

    #[test]
    fn version_option_rejects_extra_arguments() {
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("-v"),
            OsString::from("extra"),
        ];

        assert_eq!(
            select_startup(arguments),
            Err(StartupError::UnexpectedArgument)
        );
    }

    #[test]
    fn no_arguments_select_the_fixed_default_config() {
        // Given
        let arguments = [OsString::from("r2rtc")];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Ok(ConfigSelection::Default));
    }

    #[test]
    fn config_option_requires_a_value_before_file_io() {
        // Given
        let arguments = [OsString::from("r2rtc"), OsString::from("--config")];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::MissingConfigPath));
    }

    #[test]
    fn config_option_rejects_an_empty_value_before_file_io() {
        // Given
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config"),
            OsString::new(),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::EmptyConfigPath));
    }

    #[test]
    fn config_option_rejects_a_relative_path_before_file_io() {
        // Given
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config"),
            OsString::from("config.toml"),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::RelativeConfigPath));
    }

    #[test]
    fn duplicate_config_option_is_rejected_before_file_io() {
        // Given
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config"),
            OsString::from("/tmp/one.toml"),
            OsString::from("--config"),
            OsString::from("/tmp/two.toml"),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::DuplicateConfigOption));
    }

    #[test]
    fn unknown_option_is_rejected_before_file_io() {
        // Given
        let arguments = [OsString::from("r2rtc"), OsString::from("--unknown")];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::UnknownOption));
    }

    #[test]
    fn config_equals_form_is_rejected_before_file_io() {
        // Given
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config=/tmp/config.toml"),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::UnknownOption));
    }

    #[test]
    fn positional_argument_is_rejected_before_file_io() {
        // Given
        let arguments = [OsString::from("r2rtc"), OsString::from("/tmp/config.toml")];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::UnexpectedArgument));
    }

    #[test]
    fn extra_argument_is_rejected_before_file_io() {
        // Given
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config"),
            OsString::from("/tmp/config.toml"),
            OsString::from("extra"),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(selection, Err(StartupError::UnexpectedArgument));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_absolute_config_path_is_accepted() {
        use std::os::unix::ffi::OsStringExt as _;

        // Given
        let path = OsString::from_vec(b"/tmp/r2rtc-\xff.toml".to_vec());
        let arguments = [
            OsString::from("r2rtc"),
            OsString::from("--config"),
            path.clone(),
        ];

        // When
        let selection = select_config(arguments);

        // Then
        assert_eq!(
            selection,
            Ok(ConfigSelection::Absolute(Path::new(&path).to_path_buf()))
        );
    }
}
