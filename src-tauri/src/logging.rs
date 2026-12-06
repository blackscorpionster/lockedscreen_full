const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

pub(crate) fn timestamp() -> impl std::fmt::Display {
    chrono::Local::now().format(TIME_FORMAT)
}

/// `println!` with the local time in front.
macro_rules! log_info {
    ($($arg:tt)*) => {
        println!("[{}] {}", $crate::logging::timestamp(), format_args!($($arg)*))
    };
}

/// `eprintln!` with the local time in front.
macro_rules! log_error {
    ($($arg:tt)*) => {
        eprintln!("[{}] {}", $crate::logging::timestamp(), format_args!($($arg)*))
    };
}
